use crate::document_model::{Fragment, Location};
use crate::{Error, Result};
use std::{
    collections::HashMap,
    io::Read,
    path::Path,
};
const CAP: u64 = 256 * 1024 * 1024;
fn xml(zip: &mut zip::ZipArchive<std::fs::File>, name: &str) -> Result<String> {
    let entry = zip.by_name(name).map_err(|e| Error::new("extract", e))?;
    if entry.size() > CAP {
        return Err(Error::new(
            "unsupported",
            "Office XML exceeds buffer budget",
        ));
    }
    let mut text = String::new();
    entry.take(CAP + 1).read_to_string(&mut text)?;
    if text.len() as u64 > CAP {
        return Err(Error::new("unsupported", "XML exceeds buffer budget"));
    }
    Ok(text)
}
fn text(node: roxmltree::Node) -> String {
    node.descendants()
        .filter(|n| n.is_element())
        .filter_map(|n| match n.tag_name().name() {
            "t" => n.text(),
            "tab" => Some("\t"),
            "br" => Some("\n"),
            _ => None,
        })
        .collect::<String>()
}
fn attr<'a>(node: roxmltree::Node<'a, 'a>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == name)
        .map(|a| a.value())
}

/// Parses `word/numbering.xml` into `(numId, ilvl) -> numFmt` (for example
/// `bullet`, `decimal`, `lowerLetter`). Missing or malformed numbering data
/// falls back to bullets, which still renders clean Markdown lists.
fn parse_numbering(xml: &str) -> HashMap<(String, String), String> {
    let mut out = HashMap::new();
    let Ok(tree) = roxmltree::Document::parse(xml) else {
        return out;
    };
    let mut abstract_formats: HashMap<String, HashMap<String, String>> = HashMap::new();
    for abstract_num in tree
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "abstractNum")
    {
        let Some(abstract_id) = attr(abstract_num, "abstractNumId") else {
            continue;
        };
        let mut levels = HashMap::new();
        for lvl in abstract_num
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "lvl")
        {
            let ilvl = attr(lvl, "ilvl").unwrap_or("0").to_string();
            let fmt = lvl
                .children()
                .find(|n| n.is_element() && n.tag_name().name() == "numFmt")
                .and_then(|n| attr(n, "val"))
                .unwrap_or("bullet")
                .to_string();
            levels.insert(ilvl, fmt);
        }
        abstract_formats.insert(abstract_id.to_string(), levels);
    }
    for num in tree
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "num")
    {
        let Some(num_id) = attr(num, "numId") else {
            continue;
        };
        let Some(abstract_id) = num
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "abstractNumId")
            .and_then(|n| attr(n, "val"))
        else {
            continue;
        };
        let Some(levels) = abstract_formats.get(abstract_id) else {
            continue;
        };
        for (ilvl, fmt) in levels {
            out.insert((num_id.to_string(), ilvl.clone()), fmt.clone());
        }
    }
    out
}

fn paragraph_list_info(
    node: roxmltree::Node,
    numbering: &HashMap<(String, String), String>,
) -> Option<(usize, bool)> {
    let ppr = node
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "pPr")?;
    let style = ppr
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "pStyle")
        .and_then(|n| attr(n, "val"))
        .unwrap_or("")
        .to_ascii_lowercase();
    if let Some(numpr) = ppr
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "numPr")
    {
        let ilvl = numpr
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "ilvl")
            .and_then(|n| attr(n, "val"))
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0);
        let num_id = numpr
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "numId")
            .and_then(|n| attr(n, "val"))
            .unwrap_or("");
        let fmt = numbering
            .get(&(num_id.to_string(), ilvl.to_string()))
            .map(String::as_str)
            .unwrap_or("bullet");
        let ordered = !matches!(fmt.to_ascii_lowercase().as_str(), "bullet" | "none");
        return Some((ilvl, ordered));
    }
    if style.contains("listnumber") {
        return Some((0, true));
    }
    if style.contains("listbullet") || style.contains("listparagraph") {
        return Some((0, false));
    }
    None
}

fn table(node: roxmltree::Node) -> String {
    let rows = node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "tr")
        .map(|row| {
            row.children()
                .filter(|n| n.is_element() && n.tag_name().name() == "tc")
                .map(|c| text(c).replace('|', "\\|").replace('\n', " "))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    markdown_table(&rows)
}
fn markdown_table(rows: &[Vec<String>]) -> String {
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    for (i, row) in rows.iter().enumerate() {
        out.push_str(&format!(
            "| {} |\n",
            (0..width)
                .map(|c| row.get(c).cloned().unwrap_or_default().replace('|', "\\|"))
                .collect::<Vec<_>>()
                .join(" | ")
        ));
        if i == 0 {
            out.push_str(&format!("| {} |\n", vec!["---"; width].join(" | ")));
        }
    }
    out
}
pub fn extract(path: &Path) -> Result<String> {
    extract_impl(path, &mut vec![])
}
pub fn extract_fragments(path: &Path) -> Result<Vec<Fragment>> {
    let mut fragments = vec![];
    let markdown = extract_impl(path, &mut fragments)?;
    if fragments.is_empty() {
        fragments.push(Fragment {
            markdown,
            location: None,
        });
    }
    Ok(fragments)
}
fn extract_impl(path: &Path, fragments: &mut Vec<Fragment>) -> Result<String> {
    let ext = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    if matches!(ext.as_str(), "html" | "htm" | "txt" | "md") {
        if path.metadata()?.len() > CAP {
            return Err(Error::new("unsupported", "Text exceeds buffer budget"));
        }
        let s = std::fs::read_to_string(path)?;
        return Ok(if ext == "html" || ext == "htm" {
            crate::web::markdown(&s)
        } else {
            s
        });
    }
    // Bound expanded package data before parsers allocate workbook/XML structures.
    {
        let mut archive = zip::ZipArchive::new(std::fs::File::open(path)?)
            .map_err(|e| Error::new("extract", e))?;
        let mut expanded = 0u64;
        for i in 0..archive.len() {
            expanded = expanded.saturating_add(
                archive
                    .by_index(i)
                    .map_err(|e| Error::new("extract", e))?
                    .size(),
            );
            if expanded > CAP {
                return Err(Error::new(
                    "unsupported",
                    "Expanded Office package exceeds buffer budget",
                ));
            }
        }
    }
    if ext == "xlsx" {
        use calamine::Reader;
        if path.metadata()?.len() > CAP {
            return Err(Error::new("unsupported", "Workbook exceeds buffer budget"));
        }
        let mut book: calamine::Xlsx<_> = calamine::open_workbook(path)
            .map_err(|e: calamine::XlsxError| Error::new("extract", e))?;
        let mut out = String::new();
        for name in book.sheet_names().to_vec() {
            let begin = out.len();
            let range = book
                .worksheet_range(&name)
                .map_err(|e| Error::new("extract", e))?;
            out.push_str(&format!(
                "## {name}\n\n{}\n",
                markdown_table(
                    &range
                        .rows()
                        .map(|r| r.iter().map(ToString::to_string).collect())
                        .collect::<Vec<_>>()
                )
            ));
            fragments.push(Fragment {
                markdown: out[begin..].to_string(),
                location: Some(Location {
                    sheet: Some(name),
                    ..Default::default()
                }),
            });
        }
        return Ok(out);
    }
    let mut zip =
        zip::ZipArchive::new(std::fs::File::open(path)?).map_err(|e| Error::new("extract", e))?;
    if ext == "docx" {
        let s = xml(&mut zip, "word/document.xml")?;
        let tree = roxmltree::Document::parse(&s).map_err(|e| Error::new("extract", e))?;
        if tree.descendants().any(|n| {
            n.is_element()
                && [
                    "drawing",
                    "object",
                    "altChunk",
                    "footnoteReference",
                    "endnoteReference",
                ]
                .contains(&n.tag_name().name())
        }) {
            return Err(Error::new(
                "quality",
                "Document requires layout/embedded-content conversion",
            ));
        }
        let numbering = match xml(&mut zip, "word/numbering.xml") {
            Ok(numbering_xml) => parse_numbering(&numbering_xml),
            Err(_) => HashMap::new(),
        };
        let body = tree
            .descendants()
            .find(|n| {
                n.has_tag_name((
                    "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
                    "body",
                ))
            })
            .ok_or_else(|| Error::new("extract", "Missing document body"))?;
        let mut out = String::new();
        let mut in_list = false;
        for node in body.children().filter(|n| n.is_element()) {
            match node.tag_name().name() {
                "p" => {
                    if let Some((level, ordered)) = paragraph_list_info(node, &numbering) {
                        if !in_list && !out.is_empty() && !out.ends_with("\n\n") {
                            out.push('\n');
                        }
                        in_list = true;
                        let indent = "  ".repeat(level);
                        let marker = if ordered { "1." } else { "-" };
                        out.push_str(&format!("{indent}{marker} {}\n", text(node).trim()));
                        continue;
                    }
                    if in_list {
                        out.push('\n');
                        in_list = false;
                    }
                    let style = node
                        .descendants()
                        .find(|n| n.is_element() && n.tag_name().name() == "pStyle")
                        .and_then(|n| {
                            n.attributes()
                                .find(|a| a.name() == "val")
                                .map(|a| a.value())
                        })
                        .unwrap_or("");
                    let level = style
                        .to_lowercase()
                        .strip_prefix("heading")
                        .and_then(|s| s.parse::<usize>().ok())
                        .filter(|n| (1..=6).contains(n));
                    if let Some(n) = level {
                        out.push_str(&format!("{} ", "#".repeat(n)));
                    }
                    out.push_str(&text(node));
                    out.push_str("\n\n");
                }
                "tbl" => {
                    if in_list {
                        out.push('\n');
                        in_list = false;
                    }
                    out.push_str(&table(node));
                    out.push('\n');
                }
                _ => {}
            }
        }
        if in_list {
            out.push('\n');
        }
        return Ok(out);
    }
    // The presentation relationship list, not ZIP order or numeric slide names, defines slide order.
    let presentation = xml(&mut zip, "ppt/presentation.xml")?;
    let relations = xml(&mut zip, "ppt/_rels/presentation.xml.rels")?;
    let p = roxmltree::Document::parse(&presentation).map_err(|e| Error::new("extract", e))?;
    let r = roxmltree::Document::parse(&relations).map_err(|e| Error::new("extract", e))?;
    let mut out = String::new();
    for (i, slide) in p
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "sldId")
        .enumerate()
    {
        let id = slide
            .attributes()
            .find(|a| a.name() == "id" && a.namespace().is_some())
            .map(|a| a.value())
            .unwrap_or("");
        let target = r
            .descendants()
            .find(|n| n.attribute("Id") == Some(id))
            .and_then(|n| n.attribute("Target"))
            .ok_or_else(|| Error::new("extract", "Missing slide relationship"))?;
        let name = if target.starts_with('/') {
            target.trim_start_matches('/').into()
        } else {
            format!("ppt/{target}")
        };
        let s = xml(&mut zip, &name)?;
        let tree = roxmltree::Document::parse(&s).map_err(|e| Error::new("extract", e))?;
        if tree.descendants().any(|n| {
            n.is_element()
                && ["pic", "oleObj", "chart", "graphicFrame"].contains(&n.tag_name().name())
                && !n
                    .descendants()
                    .any(|c| c.is_element() && c.tag_name().name() == "tbl")
        }) {
            return Err(Error::new(
                "quality",
                "Slide contains graphical content requiring Docling",
            ));
        }
        let begin = out.len();
        out.push_str(&format!("## Slide {}\n\n", i + 1));
        for node in tree.descendants().filter(|n| {
            n.is_element()
                && (n.tag_name().name() == "p" || n.tag_name().name() == "tbl")
                && !n
                    .ancestors()
                    .skip(1)
                    .any(|p| p.is_element() && p.tag_name().name() == "tbl")
        }) {
            if node.tag_name().name() == "tbl" {
                out.push_str(&table(node));
            } else {
                if node
                    .descendants()
                    .any(|n| n.is_element() && n.tag_name().name() == "buChar")
                {
                    out.push_str("- ");
                }
                out.push_str(&text(node));
            }
            out.push_str("\n\n");
        }
        fragments.push(Fragment {
            markdown: out[begin..].to_string(),
            location: Some(Location {
                slide: Some(i as u32 + 1),
                ..Default::default()
            }),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_docx(path: &Path, document: &str, numbering: Option<&str>) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("word/document.xml", options).unwrap();
        zip.write_all(document.as_bytes()).unwrap();
        if let Some(numbering) = numbering {
            zip.start_file("word/numbering.xml", options).unwrap();
            zip.write_all(numbering.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    const DOC_NS: &str = "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"";

    #[test]
    fn docx_list_paragraphs_render_as_markdown_lists() {
        let numbering = r#"<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
            <w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/></w:lvl><w:lvl w:ilvl="1"><w:numFmt w:val="decimal"/></w:lvl></w:abstractNum>
            <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
        </w:numbering>"#;
        let document = format!(
            r#"<w:document {DOC_NS}><w:body>
            <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Lists</w:t></w:r></w:p>
            <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>First bullet</w:t></w:r></w:p>
            <w:p><w:pPr><w:numPr><w:ilvl w:val="1"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>Nested number</w:t></w:r></w:p>
            <w:p><w:r><w:t>Plain paragraph.</w:t></w:r></w:p>
            </w:body></w:document>"#
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lists.docx");
        write_docx(&path, &document, Some(numbering));
        let out = extract(&path).unwrap();
        assert!(out.starts_with("# Lists\n\n"), "{out}");
        assert!(out.contains("- First bullet\n"), "{out}");
        assert!(out.contains("  1. Nested number\n"), "{out}");
        assert!(out.contains("\n\nPlain paragraph."), "{out}");
    }

    #[test]
    fn docx_list_without_numbering_xml_defaults_to_bullets() {
        let document = format!(
            r#"<w:document {DOC_NS}><w:body>
            <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="9"/></w:numPr></w:pPr><w:r><w:t>Fallback bullet</w:t></w:r></w:p>
            </w:body></w:document>"#
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plain-lists.docx");
        write_docx(&path, &document, None);
        let out = extract(&path).unwrap();
        assert!(out.contains("- Fallback bullet"), "{out}");
    }
}
