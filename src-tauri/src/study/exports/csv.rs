use super::super::artifacts::Artifact;
use serde_json::Value;

/// Neutralizes spreadsheet formula injection before RFC 4180 quoting.
pub(super) fn neutralize_formula(cell: &str) -> String {
    let risky = cell
        .trim_start()
        .chars()
        .next()
        .is_some_and(|ch| matches!(ch, '=' | '+' | '-' | '@'));
    if risky {
        format!("'{cell}")
    } else {
        cell.to_string()
    }
}

pub(super) fn quote_cell(cell: &str) -> String {
    let cell = neutralize_formula(cell);
    if cell.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", cell.replace('"', "\"\""))
    } else {
        cell
    }
}

fn write_row(out: &mut String, cells: &[String]) {
    out.push_str(
        &cells
            .iter()
            .map(|cell| quote_cell(cell))
            .collect::<Vec<_>>()
            .join(","),
    );
    out.push_str("\r\n");
}

/// Renders tables and flashcards as UTF-8 RFC 4180 CSV.
pub(super) fn render(a: &Artifact) -> Result<Vec<u8>, String> {
    let mut out = String::new();
    match a.kind.as_str() {
        "table" => {
            let columns = a
                .body
                .get("columns")
                .and_then(Value::as_array)
                .ok_or("Invalid table columns")?;
            let rows = a
                .body
                .get("rows")
                .and_then(Value::as_array)
                .ok_or("Invalid table rows")?;
            let header: Vec<String> = columns
                .iter()
                .map(|column| column.as_str().unwrap_or_default().to_string())
                .collect();
            write_row(&mut out, &header);
            for row in rows {
                let cells = row
                    .get("cells")
                    .and_then(Value::as_array)
                    .ok_or("Invalid table row cells")?;
                let cells: Vec<String> = cells
                    .iter()
                    .map(|cell| match cell {
                        Value::Null => String::new(),
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    })
                    .collect();
                write_row(&mut out, &cells);
            }
        }
        "flashcards" => {
            let cards = a
                .body
                .get("cards")
                .and_then(Value::as_array)
                .ok_or("Invalid flashcard cards")?;
            write_row(&mut out, &["Front".into(), "Back".into()]);
            for card in cards {
                write_row(
                    &mut out,
                    &[
                        card["front"].as_str().unwrap_or_default().to_string(),
                        card["back"].as_str().unwrap_or_default().to_string(),
                    ],
                );
            }
        }
        "quiz" => {
            let questions = super::quiz_rows(&a.body)?;
            let width = questions.iter().map(|q| q.options.len()).max().unwrap_or(0);
            let mut header = vec!["Question".to_string()];
            header.extend((0..width).map(|i| format!("Option {}", super::option_letter(i))));
            header.extend(["Correct answer".into(), "Explanation".into()]);
            write_row(&mut out, &header);
            for q in questions {
                let mut row = vec![q.question];
                row.extend(q.options.into_iter());
                row.resize(width + 1, String::new());
                row.extend([super::option_letter(q.answer).to_string(), q.explanation]);
                write_row(&mut out, &row);
            }
        }
        other => return Err(format!("Unsupported CSV export for {other}")),
    }
    Ok(out.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formula_defense_prefixes_risky_cells_before_quoting() {
        assert_eq!(quote_cell("=SUM(A1:B2)"), "'=SUM(A1:B2)");
        assert_eq!(quote_cell("+1+1"), "'+1+1");
        assert_eq!(quote_cell("-5"), "'-5");
        assert_eq!(quote_cell("@cmd"), "'@cmd");
        assert_eq!(quote_cell("\t=1+1"), "'\t=1+1");
        assert_eq!(quote_cell("\n@evil"), "\"'\n@evil\"");
        assert_eq!(quote_cell("  =x"), "'  =x");
        assert_eq!(quote_cell("plain"), "plain");
        assert_eq!(quote_cell("=1,2"), "\"'=1,2\"");
        assert_eq!(quote_cell("say \"hi\""), "\"say \"\"hi\"\"\"");
    }
}
