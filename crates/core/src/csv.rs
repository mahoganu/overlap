//! RFC 4180 CSV reading and spreadsheet-safe writing.

use crate::error::{usage, Result};

#[derive(Debug, Clone, Default)]
pub struct Table {
    pub header: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

impl Table {
    pub fn column(&self, name: &str) -> Option<usize> {
        self.header.iter().position(|h| h == name)
    }
}

/// Parse CSV text; the first record is the header. Errors name a row, never a value.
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
            if record.len() > 1 || !record[0].is_empty() {
                records.push(std::mem::take(&mut record));
            } else {
                record.clear();
            }
        } else {
            field.push(c);
            field_started = true;
        }
    }
    if quoted {
        return usage(format!("CSV: unterminated quote in record {}", records.len() + 1));
    }
    if field_started || !record.is_empty() {
        record.push(field);
        records.push(record);
    }
    let mut it = records.into_iter();
    let Some(header) = it.next() else { return usage("CSV: the file is empty") };
    let header: Vec<String> = header.into_iter().map(|h| h.trim().to_string()).collect();
    for (i, h) in header.iter().enumerate() {
        if h.is_empty() {
            return usage(format!("CSV: header cell {} is empty", i + 1));
        }
        if header[..i].contains(h) {
            return usage(format!("CSV: header \"{h}\" appears twice"));
        }
    }
    let rows: Vec<Vec<String>> = it.collect();
    for (n, r) in rows.iter().enumerate() {
        if r.len() != header.len() {
            return usage(format!(
                "CSV: row {} has {} cells; the header has {}",
                n + 2,
                r.len(),
                header.len()
            ));
        }
    }
    Ok(Table { header, rows })
}

fn detect_delimiter(text: &str) -> char {
    let line = text.lines().next().unwrap_or("");
    let count = |d: char| line.matches(d).count();
    let (tabs, commas, semis) = (count('\t'), count(','), count(';'));
    if tabs > commas && tabs > semis {
        '\t'
    } else if semis > commas {
        ';'
    } else {
        ','
    }
}

/// One CSV cell. With `safe`, a cell a spreadsheet would run as a formula is prefixed with '.
pub fn cell(value: &str, safe: bool) -> String {
    let lead = value.chars().next();
    let v = if safe && matches!(lead, Some('=' | '+' | '-' | '@' | '\t' | '\r')) {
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
    fn errors_name_rows_not_values() {
        let e = parse("a,b\nsecret-value\n").unwrap_err().to_string();
        assert!(e.contains("row 2") && !e.contains("secret-value"), "{e}");
    }

    #[test]
    fn safe_output_neutralizes_formulas() {
        assert_eq!(cell("=HYPERLINK(\"x\")", true), "\"'=HYPERLINK(\"\"x\"\")\"");
        assert_eq!(cell("-12", true), "'-12");
        assert_eq!(cell("-12", false), "-12");
        assert_eq!(cell("plain", true), "plain");
    }
}
