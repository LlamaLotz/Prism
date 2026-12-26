use super::super::artifacts::Artifact;
use super::super::podcast_tts;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

fn push_shortfall(out: &mut String, body: &Value) {
    if let Some(shortfall) = body
        .get("shortfall")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        out.push_str("\n\n> **Note:** ");
        out.push_str(&shortfall.replace('\r', "").replace('\n', "\n> "));
    }
}

fn md_cell(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "<br>")
        .replace('|', "\\|")
}

fn option_letter(index: usize) -> char {
    (b'A' + (index % 26) as u8) as char
}

fn render_table(a: &Artifact) -> Result<String, String> {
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
    let mut out = format!("# {}", a.title.trim());
    push_shortfall(&mut out, &a.body);
    out.push_str("\n\n| ");
    out.push_str(
        &columns
            .iter()
            .map(|column| md_cell(column.as_str().unwrap_or_default()))
            .collect::<Vec<_>>()
            .join(" | "),
    );
    out.push_str(" |\n| ");
    out.push_str(&vec!["---"; columns.len()].join(" | "));
    out.push_str(" |");
    for row in rows {
        let cells = row
            .get("cells")
            .and_then(Value::as_array)
            .ok_or("Invalid table row cells")?;
        out.push_str("\n| ");
        out.push_str(
            &cells
                .iter()
                .map(|cell| match cell {
                    Value::Null => "—".to_string(),
                    Value::String(text) => md_cell(text),
                    other => md_cell(&other.to_string()),
                })
                .collect::<Vec<_>>()
                .join(" | "),
        );
        out.push_str(" |");
    }
    out.push('\n');
    Ok(out)
}

fn render_quiz(a: &Artifact) -> Result<String, String> {
    let questions = a
        .body
        .get("questions")
        .and_then(Value::as_array)
        .ok_or("Invalid quiz questions")?;
    let mut out = format!("# {}", a.title.trim());
    push_shortfall(&mut out, &a.body);
    for (index, question) in questions.iter().enumerate() {
        out.push_str(&format!(
            "\n\n{}. {}",
            index + 1,
            question["question"].as_str().unwrap_or_default().trim()
        ));
        let options = question
            .get("options")
            .and_then(Value::as_array)
            .ok_or("Invalid quiz options")?;
        for (option_index, option) in options.iter().enumerate() {
            out.push_str(&format!(
                "\n   {}. {}",
                option_letter(option_index),
                option.as_str().unwrap_or_default().trim()
            ));
        }
    }
    out.push_str("\n\n---\n\n## Answer Key & Explanations");
    for (index, question) in questions.iter().enumerate() {
        let options = question
            .get("options")
            .and_then(Value::as_array)
            .ok_or("Invalid quiz options")?;
        let answer = question["answer"].as_u64().unwrap_or(0) as usize;
        let letter = option_letter(answer);
        let option_text = options
            .get(answer)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let explanation = question["explanation"].as_str().unwrap_or_default().trim();
        out.push_str(&format!(
            "\n\n{}. **{}. {}** — {}",
            index + 1,
            letter,
            option_text,
            explanation
        ));
    }
    out.push('\n');
    Ok(out)
}

fn render_flashcards(a: &Artifact) -> Result<String, String> {
    let cards = a
        .body
        .get("cards")
        .and_then(Value::as_array)
        .ok_or("Invalid flashcard cards")?;
    let mut out = format!("# {}", a.title.trim());
    push_shortfall(&mut out, &a.body);
    for (index, card) in cards.iter().enumerate() {
        out.push_str(&format!(
            "\n\n### Card {}\n**Front:** {}\n**Back:** {}",
            index + 1,
            card["front"].as_str().unwrap_or_default().trim(),
            card["back"].as_str().unwrap_or_default().trim()
        ));
    }
    out.push('\n');
    Ok(out)
}

fn render_mindmap(a: &Artifact) -> Result<String, String> {
    let nodes = a
        .body
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or("Invalid mind map nodes")?;
    let mut children: HashMap<String, Vec<&Value>> = HashMap::new();
    let mut root: Option<&Value> = None;
    for node in nodes {
        node["id"].as_str().ok_or("Mind map node missing id")?;
        if node["parentId"].is_null() {
            if root.is_none() {
                root = Some(node);
            }
        } else if let Some(parent) = node["parentId"].as_str() {
            children.entry(parent.to_string()).or_default().push(node);
        }
    }
    let root = root.ok_or("Mind map has no root node")?;
    let mut out = format!("# {}", a.title.trim());
    push_shortfall(&mut out, &a.body);
    let mut visited = HashSet::new();
    fn walk(
        node: &Value,
        depth: usize,
        children: &HashMap<String, Vec<&Value>>,
        visited: &mut HashSet<String>,
        out: &mut String,
    ) -> Result<(), String> {
        let id = node["id"].as_str().ok_or("Mind map node missing id")?;
        // Cycle-safe even if a malformed body reaches the renderer.
        if !visited.insert(id.to_string()) {
            return Ok(());
        }
        let label = node["label"]
            .as_str()
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let indent = "  ".repeat(depth);
        out.push_str(&format!("\n{}- {}", indent, label));
        if let Some(kids) = children.get(id) {
            for kid in kids {
                walk(kid, depth + 1, children, visited, out)?;
            }
        }
        Ok(())
    }
    walk(root, 0, &children, &mut visited, &mut out)?;
    out.push('\n');
    Ok(out)
}

fn render_slides(a: &Artifact) -> Result<String, String> {
    let slides = a
        .body
        .get("slides")
        .and_then(Value::as_array)
        .ok_or("Invalid slides")?;
    let mut out = format!("# {}", a.title.trim());
    push_shortfall(&mut out, &a.body);
    for (index, slide) in slides.iter().enumerate() {
        if index == 0 {
            out.push_str("\n\n");
        } else {
            out.push_str("\n\n---\n\n");
        }
        out.push_str(&format!(
            "## Slide {}: {}",
            index + 1,
            slide["title"].as_str().unwrap_or_default().trim()
        ));
        if let Some(bullets) = slide["bullets"].as_array() {
            for bullet in bullets {
                let text = bullet.as_str().unwrap_or_default().trim();
                if !text.is_empty() {
                    out.push_str(&format!(
                        "\n- {}",
                        text.replace("\r\n", " ").replace(['\r', '\n'], " ")
                    ));
                }
            }
        }
        if let Some(notes) = slide["notes"]
            .as_str()
            .map(str::trim)
            .filter(|notes| !notes.is_empty())
        {
            let notes = notes
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .replace('\n', "\n> ");
            out.push_str(&format!("\n\n> **Speaker notes:** {notes}"));
        }
    }
    out.push('\n');
    Ok(out)
}

fn render_podcast(a: &Artifact) -> Result<String, String> {
    let script = podcast_tts::parse_podcast_script(&a.body)?;
    let names: HashMap<&str, &str> = script
        .speakers
        .iter()
        .map(|speaker| (speaker.id.as_str(), speaker.name.as_str()))
        .collect();
    let mut out = format!("# {}", a.title.trim());
    push_shortfall(&mut out, &a.body);
    for segment in &script.segments {
        let speaker = names
            .get(segment.speaker_id.as_str())
            .copied()
            .unwrap_or(segment.speaker_id.as_str());
        out.push_str(&format!(
            "\n\n**{}:** {}",
            speaker.trim(),
            segment.text.trim()
        ));
    }
    out.push('\n');
    Ok(out)
}

/// Renders an artifact as clean Markdown for every supported study tool.
pub(super) fn render(a: &Artifact) -> Result<String, String> {
    match a.kind.as_str() {
        "table" => render_table(a),
        "quiz" => render_quiz(a),
        "flashcards" => render_flashcards(a),
        "mindmap" => render_mindmap(a),
        "slides" => render_slides(a),
        "podcast" => render_podcast(a),
        other => Err(format!("Unsupported study tool: {other}")),
    }
}
