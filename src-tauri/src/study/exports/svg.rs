use super::super::artifacts::Artifact;
use super::xml_escape;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const MARGIN: f64 = 32.0;
const COLUMN_GAP: f64 = 72.0;
const ROW_GAP: f64 = 18.0;
const MAX_LINE_CHARS: usize = 26;
const MAX_LINES: usize = 6;
const MIN_NODE_WIDTH: f64 = 96.0;
const MAX_NODE_WIDTH: f64 = 220.0;
const LINE_HEIGHT: f64 = 18.0;
const PAD_X: f64 = 12.0;
const PAD_Y: f64 = 11.0;
const CHAR_WIDTH: f64 = 7.4;

struct LayoutNode {
    depth: usize,
    lines: Vec<String>,
    width: f64,
    height: f64,
    x: f64,
    y: f64,
    children: Vec<usize>,
    reachable: bool,
}

fn wrap_label(label: &str) -> Vec<String> {
    let normalized = label.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return vec![String::new()];
    }
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut truncated = false;
    'outer: for word in normalized.split(' ') {
        let word_len = word.chars().count();
        if !current.is_empty() && current.chars().count() + 1 + word_len <= MAX_LINE_CHARS {
            current.push(' ');
            current.push_str(word);
            continue;
        }
        if !current.is_empty() {
            lines.push(std::mem::take(&mut current));
            if lines.len() >= MAX_LINES {
                truncated = true;
                break;
            }
        }
        if word_len <= MAX_LINE_CHARS {
            current.push_str(word);
            continue;
        }
        let chars: Vec<char> = word.chars().collect();
        let mut start = 0usize;
        while start < chars.len() {
            let end = (start + MAX_LINE_CHARS).min(chars.len());
            let chunk: String = chars[start..end].iter().collect();
            start = end;
            if start < chars.len() {
                lines.push(chunk);
                if lines.len() >= MAX_LINES {
                    truncated = true;
                    break 'outer;
                }
            } else {
                current = chunk;
            }
        }
    }
    if !current.is_empty() {
        if lines.len() < MAX_LINES {
            lines.push(current);
        } else {
            truncated = true;
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    if truncated {
        if let Some(last) = lines.last_mut() {
            let mut chars: Vec<char> = last.chars().collect();
            while chars.len() >= MAX_LINE_CHARS {
                chars.pop();
            }
            let mut text: String = chars.into_iter().collect();
            text.push('…');
            *last = text;
        }
    }
    lines
}

fn assign_depth(
    index: usize,
    depth: usize,
    nodes: &mut [LayoutNode],
    visited: &mut HashSet<usize>,
) {
    if !visited.insert(index) {
        return;
    }
    nodes[index].depth = depth;
    nodes[index].reachable = true;
    let children = nodes[index].children.clone();
    for child in children {
        assign_depth(child, depth + 1, nodes, visited);
    }
}

fn layout_y(index: usize, nodes: &mut [LayoutNode], laid_out: &mut HashSet<usize>, cursor: &mut f64) {
    if !laid_out.insert(index) {
        return;
    }
    let start = *cursor;
    let children: Vec<usize> = nodes[index]
        .children
        .iter()
        .copied()
        .filter(|child| nodes[*child].reachable && !laid_out.contains(child))
        .collect();
    if children.is_empty() {
        nodes[index].y = *cursor;
        *cursor += nodes[index].height + ROW_GAP;
        return;
    }
    let mut first_center = 0.0;
    let mut last_center = 0.0;
    let mut laid_any = false;
    for (position, child) in children.into_iter().enumerate() {
        layout_y(child, nodes, laid_out, cursor);
        let center = nodes[child].y + nodes[child].height / 2.0;
        if position == 0 {
            first_center = center;
        }
        last_center = center;
        laid_any = true;
    }
    let height = nodes[index].height;
    let y = if laid_any {
        ((first_center + last_center) / 2.0 - height / 2.0).max(start)
    } else {
        start
    };
    nodes[index].y = y;
    let bottom = y + height;
    let children_bottom = *cursor - ROW_GAP;
    if bottom > children_bottom {
        *cursor = bottom + ROW_GAP;
    }
}

/// Renders a mind map as a tidy horizontal tree SVG with wrapped labels,
/// dynamically sized boxes, and cubic Bézier branch curves.
pub(super) fn render(a: &Artifact) -> Result<String, String> {
    let raw = a
        .body
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or("Invalid mind map nodes")?;
    let mut nodes: Vec<LayoutNode> = Vec::with_capacity(raw.len());
    let mut by_id: HashMap<String, usize> = HashMap::new();
    for (index, value) in raw.iter().enumerate() {
        let id = value["id"].as_str().ok_or("Mind map node missing id")?;
        let label = value["label"].as_str().unwrap_or_default();
        let lines = wrap_label(label);
        let widest = lines.iter().map(|line| line.chars().count()).max().unwrap_or(1);
        let width = ((widest as f64) * CHAR_WIDTH + 2.0 * PAD_X)
            .clamp(MIN_NODE_WIDTH, MAX_NODE_WIDTH);
        let height = (lines.len() as f64) * LINE_HEIGHT + 2.0 * PAD_Y;
        nodes.push(LayoutNode {
            depth: 0,
            lines,
            width,
            height,
            x: 0.0,
            y: 0.0,
            children: Vec::new(),
            reachable: false,
        });
        by_id.insert(id.to_string(), index);
    }
    let mut root: Option<usize> = None;
    for (index, value) in raw.iter().enumerate() {
        if value["parentId"].is_null() {
            if root.is_none() {
                root = Some(index);
            }
        } else if let Some(parent_id) = value["parentId"].as_str() {
            if let Some(&parent) = by_id.get(parent_id) {
                nodes[parent].children.push(index);
            }
        }
    }
    let root = root.ok_or("Mind map has no root node")?;
    let mut visited = HashSet::new();
    assign_depth(root, 0, &mut nodes, &mut visited);

    let max_depth = nodes
        .iter()
        .filter(|node| node.reachable)
        .map(|node| node.depth)
        .max()
        .unwrap_or(0);
    let mut column_widths = vec![0.0f64; max_depth + 1];
    for node in nodes.iter().filter(|node| node.reachable) {
        if node.width > column_widths[node.depth] {
            column_widths[node.depth] = node.width;
        }
    }
    let mut column_x = Vec::with_capacity(max_depth + 1);
    let mut x = MARGIN;
    for width in &column_widths {
        column_x.push(x);
        x += width + COLUMN_GAP;
    }
    let mut cursor = MARGIN;
    let mut laid_out = HashSet::new();
    layout_y(root, &mut nodes, &mut laid_out, &mut cursor);
    for node in nodes.iter_mut().filter(|node| node.reachable) {
        node.x = column_x[node.depth];
    }
    let total_width = (x - COLUMN_GAP + MARGIN).max(160.0).ceil();
    let total_height = (cursor - ROW_GAP + MARGIN).max(120.0).ceil();

    let mut svg = String::new();
    svg.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    svg.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {:.0} {:.0}\" width=\"{:.0}\" height=\"{:.0}\">\n",
        total_width, total_height, total_width, total_height
    ));
    svg.push_str(&format!(
        "<rect x=\"0\" y=\"0\" width=\"{:.0}\" height=\"{:.0}\" fill=\"#f8fafc\"/>\n",
        total_width, total_height
    ));
    for node in nodes.iter().filter(|node| node.reachable) {
        for &child in &node.children {
            if !nodes[child].reachable {
                continue;
            }
            let x1 = node.x + node.width;
            let y1 = node.y + node.height / 2.0;
            let x2 = nodes[child].x;
            let y2 = nodes[child].y + nodes[child].height / 2.0;
            let mid = (x1 + x2) / 2.0;
            svg.push_str(&format!(
                "<path d=\"M {:.1} {:.1} C {:.1} {:.1}, {:.1} {:.1}, {:.1} {:.1}\" fill=\"none\" stroke=\"#94a3b8\" stroke-width=\"1.5\"/>\n",
                x1, y1, mid, y1, mid, y2, x2, y2
            ));
        }
    }
    for (index, node) in nodes.iter().enumerate() {
        if !node.reachable {
            continue;
        }
        let is_root = index == root;
        let (fill, stroke, text_fill) = if is_root {
            ("#0f172a", "#0f172a", "#f8fafc")
        } else {
            ("#ffffff", "#cbd5e1", "#0f172a")
        };
        svg.push_str(&format!(
            "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"10\" fill=\"{}\" stroke=\"{}\" stroke-width=\"1.5\"/>\n",
            node.x, node.y, node.width, node.height, fill, stroke
        ));
        let text_x = node.x + PAD_X;
        let first_baseline = node.y + PAD_Y + 13.0;
        svg.push_str(&format!(
            "<text x=\"{:.1}\" y=\"{:.1}\" font-family=\"Segoe UI, Helvetica, Arial, sans-serif\" font-size=\"13\" fill=\"{}\">",
            text_x, first_baseline, text_fill
        ));
        for (line_index, line) in node.lines.iter().enumerate() {
            let dy = if line_index == 0 { 0.0 } else { LINE_HEIGHT };
            svg.push_str(&format!(
                "<tspan x=\"{:.1}\" dy=\"{:.1}\">{}</tspan>",
                text_x,
                dy,
                xml_escape(line)
            ));
        }
        svg.push_str("</text>\n");
    }
    svg.push_str("</svg>\n");
    Ok(svg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_wrap_at_about_26_chars_and_cap_lines() {
        let lines = wrap_label("A short label");
        assert_eq!(lines, vec!["A short label".to_string()]);
        let lines = wrap_label("A much longer label that should wrap across two lines cleanly");
        assert!(lines.len() >= 2, "{lines:?}");
        assert!(lines.iter().all(|line| line.chars().count() <= MAX_LINE_CHARS));
        let long = "x".repeat(200);
        let lines = wrap_label(&long);
        assert_eq!(lines.len(), MAX_LINES);
        assert!(lines.last().unwrap().ends_with('…'));
        assert!(lines.iter().all(|line| line.chars().count() <= MAX_LINE_CHARS));
    }
}
