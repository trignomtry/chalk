//! `chalk_csv`: an approved optional package. Parse and write CSV text (RFC 4180).
//!
//! ```ignore
//! let rows = chalk_csv::parse("name,qty\nTea,2\n")?;          // Vec<Vec<String>>
//! let records = chalk_csv::records("name,qty\nTea,2\n")?;      // Vec<Vec<(String, String)>>
//! let text = chalk_csv::write(&rows);
//! ```

/// Parses CSV into rows of fields. Handles quoted fields, doubled quotes and CRLF.
/// Fails on an unterminated quote. At most 100,000 rows are returned.
pub fn parse(text: &str) -> Result<Vec<Vec<String>>, String> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    let mut any = false;
    while let Some(c) = chars.next() {
        any = true;
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
            continue;
        }
        match c {
            '"' if field.is_empty() => in_quotes = true,
            ',' => row.push(std::mem::take(&mut field)),
            '\r' => {}
            '\n' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
                if rows.len() > 100_000 {
                    return Err("too many rows".into());
                }
            }
            c => field.push(c),
        }
    }
    if in_quotes {
        return Err("unterminated quoted field".into());
    }
    if any && (!field.is_empty() || !row.is_empty()) {
        row.push(field);
        rows.push(row);
    }
    Ok(rows)
}

/// Parses CSV whose first row is a header into `(column, value)` records.
pub fn records(text: &str) -> Result<Vec<Vec<(String, String)>>, String> {
    let rows = parse(text)?;
    let mut iter = rows.into_iter();
    let Some(header) = iter.next() else {
        return Ok(Vec::new());
    };
    Ok(iter
        .filter(|r| !(r.len() == 1 && r[0].is_empty()))
        .map(|r| {
            header
                .iter()
                .enumerate()
                .map(|(i, h)| (h.trim().to_string(), r.get(i).cloned().unwrap_or_default()))
                .collect()
        })
        .collect())
}

/// Writes rows as CSV, quoting fields that need it.
pub fn write(rows: &[Vec<String>]) -> String {
    let mut out = String::new();
    for row in rows {
        for (i, f) in row.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            if f.contains([',', '"', '\n', '\r']) {
                out.push('"');
                out.push_str(&f.replace('"', "\"\""));
                out.push('"');
            } else {
                out.push_str(f);
            }
        }
        out.push('\n');
    }
    out
}
