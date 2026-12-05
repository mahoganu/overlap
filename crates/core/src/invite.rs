//! Invitation tokens: `ovl1.` + base64url(JSON { secret, terms, mailbox, expires }).
//! The token is a credential: whoever holds it can take the acceptor's place until it is used.

use serde::{Deserialize, Serialize};

use crate::error::{usage, Result};
use crate::terms::Terms;
use crate::util::{b64u, from_b64u, random_bytes};

pub const PREFIX: &str = "ovl1.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invitation {
    pub secret: String,
    pub terms: Terms,
    /// Where to meet: an https:// mailbox server, or a folder or sftp:// path both can reach.
    pub mailbox: String,
    /// Unix seconds after which the acceptor refuses the token.
    pub expires: u64,
}

impl Invitation {
    pub fn new(terms: Terms, mailbox: String, now: u64, valid_hours: u64) -> Result<Invitation> {
        terms.validate()?;
        Ok(Invitation { secret: b64u(&random_bytes::<32>()), terms, mailbox, expires: now + valid_hours * 3600 })
    }

    pub fn secret_bytes(&self) -> Result<[u8; 32]> {
        from_b64u(&self.secret)
            .and_then(|b| b.try_into().ok())
            .map_or_else(|| usage("invitation: the secret is malformed"), Ok)
    }

    pub fn encode(&self) -> String {
        format!("{PREFIX}{}", b64u(&serde_json::to_vec(self).expect("serialize")))
    }

    /// Decode and check a token; `now` in unix seconds.
    pub fn decode(token: &str, now: u64) -> Result<Invitation> {
        let t: String = token.chars().filter(|c| !c.is_whitespace()).collect();
        let Some(body) = t.strip_prefix(PREFIX) else {
            return usage("that is not an overlap invitation (it should start with \"ovl1.\")");
        };
        let Some(json) = from_b64u(body) else { return usage("the invitation is damaged; copy it again") };
        let inv: Invitation =
            serde_json::from_slice(&json).map_err(|_| crate::Error::Usage("the invitation is damaged; copy it again".into()))?;
        inv.secret_bytes()?;
        inv.terms.validate()?;
        if now > inv.expires {
            return usage("the invitation has expired; ask for a new one");
        }
        Ok(inv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_expiry() {
        let inv = Invitation::new(Terms::default_match(), "https://m.example".into(), 1000, 24).unwrap();
        let tok = inv.encode();
        assert!(tok.starts_with(PREFIX));
        let wrapped: String = tok.chars().collect::<Vec<_>>().chunks(40).map(|c| c.iter().collect::<String>()).collect::<Vec<_>>().join("\n");
        assert_eq!(Invitation::decode(&wrapped, 2000).unwrap(), inv);
        assert!(Invitation::decode(&tok, 1000 + 24 * 3600 + 1).is_err());
        assert!(Invitation::decode("ovl1.@@@", 0).is_err());
        assert!(Invitation::decode("hello", 0).is_err());
    }
}
