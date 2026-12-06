//! Tables from spreadsheets (CSV here; Excel in the app), and spreadsheet-safe CSV writing.

use crate::error::{usage, Result};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Table {
    pub header: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

impl Table {
    pub fn column(&self, name: &str) -> Option<usize> {
        self.header.iter().position(|h| h == name)
    }

    /// Build a table from raw records the way people lay out spreadsheets: skip title rows above
    /// the header, name empty headers ("Column G") and repeated ones ("Name (2)"), drop blank
    /// rows and columns, and pad short rows.
    pub fn from_records(records: Vec<Vec<String>>) -> Result<Table> {
        let filled = |r: &[String]| r.iter().filter(|c| !c.trim().is_empty()).count();
        let mut rows: Vec<Vec<String>> = records.into_iter().filter(|r| filled(r) > 0).collect();
        let widest = rows.iter().take(20).map(|r| filled(r)).max().unwrap_or(0);
        let Some(h) = rows.iter().take(20).position(|r| filled(r) >= widest.div_ceil(2).max(2.min(widest))) else {
            return usage("The file is empty.");
        };
        let mut header = rows.remove(h);
        rows.drain(..h);
        let width = rows.iter().map(Vec::len).chain([header.len()]).max().unwrap_or(0);
        header.resize(width, String::new());
        for r in &mut rows {
            r.resize(width, String::new());
        }
        // Drop columns with neither a header nor any value.
        let keep: Vec<bool> =
            (0..width).map(|c| !header[c].trim().is_empty() || rows.iter().any(|r| !r[c].trim().is_empty())).collect();
        let pick = |r: Vec<String>| r.into_iter().zip(&keep).filter(|(_, k)| **k).map(|(v, _)| v).collect::<Vec<_>>();
        let mut header: Vec<String> = pick(header).into_iter().map(|h| h.trim().to_string()).collect();
        let rows: Vec<Vec<String>> = rows.into_iter().map(pick).collect();
        for i in 0..header.len() {
            if header[i].is_empty() {
                header[i] = format!("Column {}", column_letter(i));
            }
            let base = header[i].clone();
            let mut n = 1;
            while header[..i].contains(&header[i]) {
                n += 1;
                header[i] = format!("{base} ({n})");
            }
        }
        Ok(Table { header, rows })
    }
}

fn column_letter(i: usize) -> String {
    let mut n = i + 1;
    let mut s = String::new();
    while n > 0 {
        s.insert(0, (b'A' + ((n - 1) % 26) as u8) as char);
        n = (n - 1) / 26;
    }
    s
}

/// Parse CSV text (comma, semicolon or tab separated).
pub fn parse(text: &str) -> Result<Table> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let delim = detect_delimiter(text);
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut record: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut field_started = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    quoted = false;
                }
            } else {
                field.push(c);
            }
        } else if c == '"' && !field_started {
            quoted = true;
            field_started = true;
        } else if c == delim {
            record.push(std::mem::take(&mut field));
            field_started = false;
        } else if c == '\n' || c == '\r' {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            record.push(std::mem::take(&mut field));
            field_started = false;
            records.push(std::mem::take(&mut record));
        } else {
            field.push(c);
            field_started = true;
        }
    }
    if quoted {
        return usage(format!("A quote in row {} is never closed, so the file can't be read.", records.len() + 1));
    }
    if field_started || !record.is_empty() {
        record.push(field);
        records.push(record);
    }
    Table::from_records(records)
}

/// The separator used most on the first line, not counting characters inside quotes.
fn detect_delimiter(text: &str) -> char {
    let (mut quoted, mut counts) = (false, [0usize; 3]);
    for c in text.chars() {
        if !quoted && (c == '\n' || c == '\r') {
            break;
        }
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => counts[0] += 1,
            ';' if !quoted => counts[1] += 1,
            '\t' if !quoted => counts[2] += 1,
            _ => {}
        }
    }
    if counts[2] > counts[0] && counts[2] > counts[1] {
        '\t'
    } else if counts[1] > counts[0] {
        ';'
    } else {
        ','
    }
}

/// One CSV cell. With `safe`, a cell a spreadsheet would run as a formula is prefixed with '.
pub fn cell(value: &str, safe: bool) -> String {
    let lead = value.trim_start_matches([' ', '\u{a0}']).chars().next();
    let v = if safe && matches!(lead, Some('=' | '+' | '-' | '@' | '\t' | '\r' | '\n')) {
        format!("'{value}")
    } else {
        value.to_string()
    };
    if v.contains(['"', ',', '\r', '\n']) || v.trim() != v {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v
    }
}

pub fn write(header: &[String], rows: &[Vec<String>], safe: bool) -> String {
    let line = |r: &[String]| r.iter().map(|c| cell(c, safe)).collect::<Vec<_>>().join(",");
    let mut out = line(header);
    out.push_str("\r\n");
    for r in rows {
        out.push_str(&line(r));
        out.push_str("\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quotes_crlf_and_bom() {
        let t = parse("\u{feff}a,b\r\n\"x,1\",\"he said \"\"hi\"\"\"\r\n\"\",2\n").unwrap();
        assert_eq!(t.header, ["a", "b"]);
        assert_eq!(t.rows, [vec!["x,1", "he said \"hi\""], vec!["", "2"]]);
    }

    #[test]
    fn real_world_layouts() {
        // A title row, a blank row, an empty and a repeated header, a stray note, a short row.
        let t = parse("Client list 2026\n\nName,,Name,DOB\nAnn,x,A2,1990-01-02,see note\n,,,\nBo,y,B2\n").unwrap();
        assert_eq!(t.header, ["Name", "Column B", "Name (2)", "DOB", "Column E"]);
        assert_eq!(t.rows.len(), 2);
        assert_eq!(t.rows[1], ["Bo", "y", "B2", "", ""]);
    }

    #[test]
    fn delimiter_ignores_quoted_commas() {
        let t = parse("\"Last, First\";DOB;Zip\nLee, Ann;1990-01-02;20001\n").unwrap();
        assert_eq!(t.header, ["Last, First", "DOB", "Zip"]);
    }

    #[test]
    fn errors_name_rows_not_values() {
        let e = parse("a,b\n\"secret-value,1\n").unwrap_err().to_string();
        assert!(e.contains("row 2") && !e.contains("secret-value"), "{e}");
    }

    #[test]
    fn safe_output_neutralizes_formulas() {
        assert_eq!(cell("=HYPERLINK(\"x\")", true), "\"'=HYPERLINK(\"\"x\"\")\"");
        assert_eq!(cell("  =1+1", true), "'  =1+1");
        assert_eq!(cell("-12", true), "'-12");
        assert_eq!(cell("-12", false), "-12");
        assert_eq!(cell("plain", true), "plain");
    }
}
