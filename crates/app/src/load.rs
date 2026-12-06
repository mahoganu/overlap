//! Open whatever spreadsheet someone has: CSV or text (UTF-8, UTF-16 or Windows-1252), or an
//! Excel / LibreOffice workbook (its first sheet with data).

use calamine::{open_workbook_auto, Data, Reader};
use chrono::{Datelike, Timelike};
use overlap_core::csv::{self, Table};
use std::path::Path;

pub fn open(path: &Path) -> Result<Table, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    if matches!(ext.as_str(), "xlsx" | "xlsm" | "xls" | "xlsb" | "ods") {
        return open_workbook(path);
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Couldn't open the file: {e}"))?;
    csv::parse(&decode(bytes)).map_err(|e| e.to_string())
}

/// Text in whichever encoding spreadsheet programs save: UTF-16 ("Unicode Text"), UTF-8, or the
/// Windows-1252 that older Excel uses for "CSV".
fn decode(bytes: Vec<u8>) -> String {
    let utf16 = |b: &[u8], le: bool| {
        let units: Vec<u16> =
            b.as_chunks::<2>().0.iter().map(|c| if le { u16::from_le_bytes(*c) } else { u16::from_be_bytes(*c) }).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes.as_slice() {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, true),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, false),
        _ => String::from_utf8(bytes).unwrap_or_else(|e| e.into_bytes().iter().map(|&b| windows_1252(b)).collect()),
    }
}

fn windows_1252(b: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}',
        '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
    ];
    if (0x80..0xA0).contains(&b) { HIGH[(b - 0x80) as usize] } else { b as char }
}

fn open_workbook(path: &Path) -> Result<Table, String> {
    let mut wb = open_workbook_auto(path).map_err(|_| "Couldn't read this spreadsheet. Try saving it as CSV.".to_string())?;
    for name in wb.sheet_names() {
        let Ok(range) = wb.worksheet_range(&name) else { continue };
        if range.used_cells().next().is_none() {
            continue;
        }
        let records = range.rows().map(|r| r.iter().map(cell).collect()).collect();
        return Table::from_records(records).map_err(|e| e.to_string());
    }
    Err("The spreadsheet is empty.".into())
}

fn cell(d: &Data) -> String {
    match d {
        Data::Empty | Data::Error(_) => String::new(),
        Data::String(s) => s.clone(),
        Data::Int(i) => i.to_string(),
        Data::Float(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", *f as i64),
        // Shortest form that keeps the value: 0.30000000000000004 becomes 0.3.
        Data::Float(f) => format!("{:.10}", f).trim_end_matches('0').trim_end_matches('.').to_string(),
        Data::Bool(b) => b.to_string(),
        // as_datetime applies the workbook's 1900 or 1904 date system.
        Data::DateTime(dt) => match dt.as_datetime() {
            Some(t) if t.num_seconds_from_midnight() == 0 => t.format("%Y-%m-%d").to_string(),
            Some(t) => t.format("%Y-%m-%d %H:%M").to_string(),
            None => String::new(),
        },
        Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
    }
}

/// This year, for checking birth dates.
pub fn current_year() -> i32 {
    chrono::Local::now().year()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings() {
        assert_eq!(decode(b"\xFF\xFEa\0,\0b\0".to_vec()), "a,b");
        assert_eq!(decode("Šimek".as_bytes().to_vec()), "Šimek");
        assert_eq!(decode(b"\x8aimek \x92".to_vec()), "Šimek ’");
    }

    #[test]
    fn excel_cells() {
        use calamine::{ExcelDateTime, ExcelDateTimeType};
        let date = |v: f64, is_1904: bool| cell(&Data::DateTime(ExcelDateTime::new(v, ExcelDateTimeType::DateTime, is_1904)));
        assert_eq!(date(32936.0, false), "1990-03-04");
        assert_eq!(date(32936.0 - 1462.0, true), "1990-03-04", "the 1904 date system");
        assert_eq!(date(32936.5, false), "1990-03-04 12:00");
        assert_eq!(cell(&Data::Float(0.1 + 0.2)), "0.3");
        assert_eq!(cell(&Data::Float(2134.0)), "2134");
        assert!(current_year() >= 2026);
    }
}
