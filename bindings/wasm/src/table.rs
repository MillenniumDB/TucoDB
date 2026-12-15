use std::fmt::Write;

use crate::values::ResolvedValue;

/// Formats query results as an ASCII table matching the `hupaludb` CLI, Python, and Node bindings.
pub fn format_ascii_table(columns: &[String], rows: &[Vec<ResolvedValue>]) -> String {
    if columns.is_empty() {
        return "(Empty result set)".to_string();
    }

    let formatted_rows: Vec<Vec<String>> = rows
        .iter()
        .map(|row| row.iter().map(ResolvedValue::format_cell).collect())
        .collect();

    let mut widths: Vec<usize> = columns.iter().map(|h| h.chars().count()).collect();
    for row in &formatted_rows {
        for (i, cell) in row.iter().enumerate() {
            if let Some(w) = widths.get_mut(i) {
                *w = (*w).max(cell.chars().count());
            }
        }
    }

    let mut out = String::new();
    write_border(&mut out, &widths, '-');

    out.push('|');
    for (i, h) in columns.iter().enumerate() {
        let _ = write!(out, " {:<width$} |", h, width = widths[i]);
    }
    out.push('\n');

    write_border(&mut out, &widths, '=');

    for row in &formatted_rows {
        out.push('|');
        for (i, cell) in row.iter().enumerate() {
            let _ = write!(out, " {:<width$} |", cell, width = widths[i]);
        }
        out.push('\n');
    }

    write_border(&mut out, &widths, '-');

    let suffix = if rows.len() == 1 { "" } else { "s" };
    let _ = write!(out, "({} row{})", rows.len(), suffix);
    out
}

fn write_border(out: &mut String, widths: &[usize], fill: char) {
    out.push('+');
    for &w in widths {
        out.push(fill);
        for _ in 0..w {
            out.push(fill);
        }
        out.push(fill);
        out.push('+');
    }
    out.push('\n');
}
