//! What a run leaves behind: the result CSV (this party's matched rows) and an exchange record
//! that holds counts and hashes but no record values.

use serde::Serialize;

use crate::csv::{self, Table};
use crate::exchange::{level_name, Outcome, Stats};
use crate::keys::Columns;
use crate::terms::{Role, Terms};
use crate::util::hex;

/// One row per match: this party's id (or row number), the key that matched, and what the
/// partner sent. With `safe`, cells a spreadsheet would run as formulas are neutralized.
pub fn result_csv(terms: &Terms, role: Role, table: &Table, columns: &Columns, outcome: &Outcome, safe: bool) -> String {
    let id_col = columns.id.as_ref().and_then(|c| table.column(c));
    let mut header = vec![columns.id.clone().unwrap_or_else(|| "row".into()), "matched_on".into()];
    header.extend(terms.send.by(role.other()).iter().map(|l| format!("partner_{l}")));
    let rows: Vec<Vec<String>> = outcome
        .matches
        .iter()
        .map(|m| {
            let mut r = vec![
                match id_col {
                    Some(c) => table.rows[m.row][c].clone(),
                    None => (m.row + 2).to_string(),
                },
                level_name(terms, m.level),
            ];
            r.extend(m.received.iter().cloned());
            r
        })
        .collect();
    csv::write(&header, &rows, safe)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Record<'a> {
    pub tool: &'static str,
    pub version: &'static str,
    pub protocol: u32,
    pub finished_at: u64,
    pub role: Role,
    pub terms_hash: String,
    pub terms: &'a Terms,
    pub count: Option<u64>,
    pub matches: usize,
    pub recovered_interrupted_run: bool,
    pub stats: &'a Stats,
}

pub fn record_json(terms: &Terms, role: Role, outcome: &Outcome, finished_at: u64) -> String {
    let r = Record {
        tool: "overlap",
        version: env!("CARGO_PKG_VERSION"),
        protocol: crate::session::PROTOCOL,
        finished_at,
        role,
        terms_hash: hex(&terms.hash()),
        terms,
        count: outcome.count,
        matches: outcome.matches.len(),
        recovered_interrupted_run: outcome.used_previous,
        stats: &outcome.stats,
    };
    serde_json::to_string_pretty(&r).expect("serialize")
}
