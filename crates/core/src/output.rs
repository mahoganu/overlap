//! The results file: this side's matched rows, which details matched, and the partner's
//! shared columns. Cells a spreadsheet would run as formulas are neutralized.

use crate::csv::{self, Table};
use crate::exchange::{Outcome, Plan};
use crate::fields::key_label;

pub fn results_csv(table: &Table, plan: &Plan, outcome: &Outcome) -> String {
    let mut header = table.header.clone();
    header.push("Matched on".into());
    header.extend(plan.their_share.iter().map(|c| format!("Partner: {c}")));
    let rows: Vec<Vec<String>> = outcome
        .matches
        .iter()
        .map(|m| {
            let mut r = table.rows[m.row].clone();
            r.push(key_label(&plan.keys[m.level]));
            r.extend(m.received.iter().cloned());
            r
        })
        .collect();
    csv::write(&header, &rows, true)
}
