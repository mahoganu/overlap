//! Open whatever spreadsheet someone has: CSV, TSV, or Excel / LibreOffice (first sheet).

use calamine::{open_workbook_auto, Data, Reader};
use overlap_core::csv::{self, Table};
use std::path::Path;

pub fn open(path: &Path) -> Result<Table, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    match ext.as_str() {
        "xlsx" | "xlsm" | "xls" | "xlsb" | "ods" => open_workbook(path),
        _ => {
            let bytes = std::fs::read(path).map_err(|e| format!("Couldn't open the file: {e}"))?;
            let text = match String::from_utf8(bytes) {
                Ok(t) => t,
                // Older Excel "CSV" exports are Windows-1252; Latin-1 is close enough for names.
                Err(e) => e.into_bytes().iter().map(|&b| b as char).collect(),
            };
            csv::parse(&text).map_err(|e| e.to_string())
        }
    }
}

fn open_workbook(path: &Path) -> Result<Table, String> {
    let mut wb = open_workbook_auto(path).map_err(|_| "Couldn't read this spreadsheet. Try saving it as CSV.".to_string())?;
    let range = wb
        .worksheet_range_at(0)
        .ok_or("The spreadsheet has no sheets.")?
        .map_err(|_| "Couldn't read the first sheet. Try saving it as CSV.".to_string())?;
    let mut rows = range.rows().map(|r| r.iter().map(cell).collect::<Vec<String>>());
    let header = rows.next().ok_or("The first sheet is empty.")?;
    let width = header.len();
    let rows: Vec<Vec<String>> = rows
        .filter(|r| r.iter().any(|c| !c.is_empty()))
        .map(|mut r| {
            r.resize(width, String::new());
            r
        })
        .collect();
    let text = csv::write(&header, &rows, false);
    csv::parse(&text).map_err(|e| e.to_string())
}

fn cell(d: &Data) -> String {
    match d {
        Data::Empty | Data::Error(_) => String::new(),
        Data::String(s) => s.clone(),
        Data::Int(i) => i.to_string(),
        Data::Float(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", *f as i64),
        Data::Float(f) => f.to_string(),
        Data::Bool(b) => b.to_string(),
        Data::DateTime(dt) => excel_date(dt.as_f64()),
        Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
    }
}

/// An Excel serial date (days since 1899-12-30) as YYYY-MM-DD.
fn excel_date(serial: f64) -> String {
    let days = serial.floor() as i64 - 25_569; // days from 1970-01-01
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// This year, for checking birth dates.
pub fn current_year() -> i32 {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    excel_date((secs / 86_400) as f64 + 25_569.0)[..4].parse().unwrap_or(2026)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excel_serial_dates() {
        assert_eq!(excel_date(32936.0), "1990-03-04");
        assert_eq!(excel_date(36586.0), "2000-03-01");
        assert_eq!(excel_date(25569.0), "1970-01-01");
        assert!(current_year() >= 2026);
    }
}
