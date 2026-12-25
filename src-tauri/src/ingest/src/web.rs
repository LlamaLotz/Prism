use crate::{Error, Extraction, Result};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::Read,
    time::Duration,
};
use url::Url;
const CAP: u64 = 140 * 1024 * 1024;
/// Minimum cleaned prose words for a crawled sub-link to be considered content.
pub const MIN_CRAWL_WORDS: usize = 120;
/// Directory/index pages whose lines are mostly short link-only list items are
/// rejected above this ratio.
pub const MAX_LINK_LIST_RATIO: f64 = 0.60;
/// TF-IDF fallback threshold for same-host candidate selection.
pub const TFIDF_SIMILARITY_THRESHOLD: f32 = 0.12;
const SUBLINK_FETCH_WORKERS: usize = 4;
const SUBLINK_PAGE_TIMEOUT_SECS: u64 = 10;
/// Upper bound on HTML fed to the Markdown converter; larger pages are
/// truncated at a char boundary after the main/article subtree is selected.
const MAX_CONVERT_BYTES: usize = 2 * 1024 * 1024;
/// Upper bound on links harvested per page; crawls only need discovery order.
const MAX_LINKS_PER_PAGE: usize = 2000;
/// Pages fetched concurrently per crawl round; output stays in BFS order.
const CRAWL_WORKERS: usize = 4;
fn main_selector() -> &'static scraper::Selector {
    static SELECTOR: std::sync::OnceLock<scraper::Selector> = std::sync::OnceLock::new();
    SELECTOR.get_or_init(|| scraper::Selector::parse("main, article").unwrap())
}
fn remove_selector() -> &'static scraper::Selector {
    static SELECTOR: std::sync::OnceLock<scraper::Selector> = std::sync::OnceLock::new();
    SELECTOR.get_or_init(|| {
        // img/picture carry no extractable value (media is never downloaded);
        // their attribute dumps are pure noise. figure/figcaption text stays.
        // Wikipedia/Vector chrome (edit links, navboxes, infoboxes, reference
        // lists, categories, site header/sidebar) is stripped right at ingest
        // time so clipped notes never contain navigation boilerplate.
        scraper::Selector::parse(
            "script, style, nav, footer, header, aside, noscript, iframe, button, img, picture, \
             form, dialog, [role=\"navigation\"], [role=\"banner\"], [role=\"contentinfo\"], \
             [aria-hidden=\"true\"], .sidebar, .menu, .navbar, .breadcrumb, .cookie-banner, \
             .newsletter, .comments, .share, .related-posts, \
             .mw-editsection, .navbox, .vertical-navbox, .infobox, .reference, .reflist, \
             .hatnote, .toc, #toc, .catlinks, .sistersitebox, .mw-jump-link, .vector-header, \
             .vector-column-start, .vector-column-end, .vector-page-toolbar, #mw-navigation, \
             #p-lang-btn, .printfooter, .noprint",
        )
        .unwrap()
    })
}
fn title_selector() -> &'static scraper::Selector {
    static SELECTOR: std::sync::OnceLock<scraper::Selector> = std::sync::OnceLock::new();
    SELECTOR.get_or_init(|| scraper::Selector::parse("title").unwrap())
}
fn link_selector() -> &'static scraper::Selector {
    static SELECTOR: std::sync::OnceLock<scraper::Selector> = std::sync::OnceLock::new();
    SELECTOR.get_or_init(|| scraper::Selector::parse("a[href]").unwrap())
}
fn nested_table_selector() -> &'static scraper::Selector {
    static SELECTOR: std::sync::OnceLock<scraper::Selector> = std::sync::OnceLock::new();
    SELECTOR.get_or_init(|| scraper::Selector::parse("table table").unwrap())
}
/// Largest main/article subtree serialized; falls back to the full document.
fn content_html(doc: &scraper::Html, html: &str) -> String {
    doc.select(main_selector())
        .max_by_key(|n| n.text().map(str::len).sum::<usize>())
        .map(|e| e.html())
        .unwrap_or_else(|| html.into())
}
fn truncate_bytes(mut content: String) -> String {
    if content.len() > MAX_CONVERT_BYTES {
        let mut end = MAX_CONVERT_BYTES;
        while !content.is_char_boundary(end) {
            end -= 1;
        }
        content.truncate(end);
    }
    content
}
fn fragment_to_markdown(content: &str) -> String {
    let mut fragment = scraper::Html::parse_fragment(content);
    let ids = fragment
        .select(remove_selector())
        .map(|n| n.id())
        .collect::<Vec<_>>();
    for id in ids {
        if let Some(mut n) = fragment.tree.get_mut(id) {
            n.detach();
        }
    }
    flatten_nested_tables(&mut fragment);
    let markdown = collapse_table_padding(html2md::parse_html(&fragment.html()).trim());
    sanitize_markdown_links(&markdown)
}
/// html2md renders `<a href="#cite_note-1">[1]</a>` as `[[1]](#cite_note-1)`.
/// Left alone that looks exactly like a wiki-link and creates phantom graph
/// nodes, so citation-shaped links become ordinary Markdown. Script-capable
/// destinations are dropped, keeping only their safe link text. Real
/// `[[wiki links]]` are preserved byte-for-byte.
pub fn sanitize_markdown_links(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut cursor = 0;
    while let Some(offset) = markdown[cursor..].find('[') {
        let start = cursor + offset;
        out.push_str(&markdown[cursor..start]);
        let citation = markdown[start..].starts_with("[[");
        let Some(end) = matching_bracket(markdown, start) else {
            out.push_str(&markdown[start..]);
            return out;
        };
        let after = end + 1;
        if after < markdown.len() && markdown.as_bytes()[after] == b'(' {
            if let Some(close) = matching_paren(markdown, after) {
                let label = if citation {
                    &markdown[start + 2..end - 1]
                } else {
                    &markdown[start + 1..end]
                };
                let destination = &markdown[after + 1..close];
                if unsafe_markdown_target(destination) {
                    out.push('[');
                    out.push_str(label);
                    out.push(']');
                } else if citation {
                    out.push('[');
                    out.push_str(label);
                    out.push_str("](");
                    out.push_str(destination);
                    out.push(')');
                } else {
                    out.push_str(&markdown[start..=close]);
                }
                cursor = close + 1;
                continue;
            }
        }
        out.push_str(&markdown[start..after]);
        cursor = after;
    }
    out.push_str(&markdown[cursor..]);
    out
}
fn matching_bracket(text: &str, start: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut escaped = false;
    for (offset, ch) in text[start..].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '[' => depth += 1,
            ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(start + offset);
                }
            }
            _ => {}
        }
    }
    None
}
fn matching_paren(text: &str, start: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut escaped = false;
    for (offset, ch) in text[start..].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(start + offset);
                }
            }
            _ => {}
        }
    }
    None
}
fn unsafe_markdown_target(destination: &str) -> bool {
    let target = destination
        .trim()
        .trim_start_matches('<')
        .trim_matches(|c| c == '"' || c == '\'')
        .trim();
    let lower = target.to_ascii_lowercase();
    ["javascript:", "data:", "vbscript:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
}
/// html2md pads every cell to its column's max width, so one giant cell
/// makes every row kilobytes wide. Collapse padding on table rows only;
/// all other lines pass through byte-identical.
fn collapse_table_padding(md: &str) -> String {
    md.lines()
        .map(|line| {
            if !line.starts_with('|') {
                return line.to_owned();
            }
            // Split on unescaped pipes so `\|` inside cells survives.
            let mut cells = Vec::new();
            let mut current = String::new();
            let mut chars = line.chars();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    current.push(c);
                    if let Some(next) = chars.next() {
                        current.push(next);
                    }
                } else if c == '|' {
                    cells.push(std::mem::take(&mut current));
                } else {
                    current.push(c);
                }
            }
            cells.push(current);
            // Separator rows collapse to minimal dashes (edge colons kept);
            // trimming alone cannot shrink them since dashes are content.
            // Detection strips edge colons: a data row of all-dash cells is
            // visually a separator anyway, so collapsing it is harmless.
            let is_separator = cells.iter().filter(|c| !c.trim().is_empty()).all(|c| {
                let t = c.trim().strip_prefix(':').unwrap_or(c.trim());
                let t = t.strip_suffix(':').unwrap_or(t);
                !t.is_empty() && t.chars().all(|ch| ch == '-')
            });
            if is_separator {
                let trailing = cells.pop().unwrap_or_default();
                let mut out = String::new();
                for cell in cells {
                    if out.is_empty() {
                        out.push('|');
                    }
                    let t = cell.trim();
                    if t.is_empty() {
                        out.push_str("  |");
                    } else {
                        out.push(' ');
                        if t.starts_with(':') {
                            out.push(':');
                        }
                        out.push_str("---");
                        if t.ends_with(':') {
                            out.push(':');
                        }
                        out.push_str(" |");
                    }
                }
                out.push_str(trailing.trim_end());
                return out;
            }
            // Preserve leading/trailing pipes; trim interior cells. Separator
            // rows stay valid: trimming removes spaces, never the dashes.
            let trailing = cells.pop().unwrap_or_default();
            let mut out = String::new();
            for cell in cells {
                if out.is_empty() {
                    out.push('|');
                }
                out.push(' ');
                out.push_str(cell.trim());
                out.push_str(" |");
            }
            out.push_str(trailing.trim_end());
            out
        })
        .collect::<Vec<_>>()
        .join("\n")
}
/// html2md never finishes on deeply nested tables (route maps, navboxes:
/// hundreds of KB with dozens of nested tables). Flatten any table inside
/// another table to div/p so its text survives in reading order without the
/// nesting blowup. Top-level content tables are untouched.
fn flatten_nested_tables(fragment: &mut scraper::Html) {
    let nested: Vec<_> = fragment
        .select(nested_table_selector())
        .map(|n| n.id())
        .collect();
    for id in nested {
        let members: Vec<_> = fragment
            .tree
            .get(id)
            .map(|n| n.descendants().map(|d| d.id()).collect())
            .unwrap_or_default();
        for member in members {
            let action = fragment.tree.get(member).and_then(|n| match n.value() {
                scraper::node::Node::Element(el) => {
                    let tag: &str = &el.name.local;
                    match tag {
                        "table" | "thead" | "tbody" | "tfoot" | "tr" | "colgroup" => Some("div"),
                        "td" | "th" | "caption" => Some("p"),
                        "col" => Some(""),
                        _ => None,
                    }
                }
                _ => None,
            });
            match action {
                // col carries no text; drop it.
                Some("") => {
                    if let Some(mut node) = fragment.tree.get_mut(member) {
                        node.detach();
                    }
                }
                Some(name) => {
                    if let Some(mut node) = fragment.tree.get_mut(member) {
                        if let scraper::node::Node::Element(el) = node.value() {
                            el.name.local = name.into();
                        }
                    }
                }
                None => {}
            }
        }
    }
}
pub fn markdown(html: &str) -> String {
    let doc = scraper::Html::parse_document(html);
    fragment_to_markdown(&truncate_bytes(content_html(&doc, html)))
}
pub fn client(host: Option<String>) -> Result<reqwest::blocking::Client> {
    client_with_timeout(host, 30)
}
fn client_with_timeout(host: Option<String>, timeout_secs: u64) -> Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent("Prism/1.0")
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= 10 {
                return attempt.error("Too many redirects");
            }
            if host
                .as_ref()
                .is_some_and(|h| attempt.url().host_str() != Some(h))
            {
                return attempt.error("Cross-host crawl redirect");
            }
            if !matches!(attempt.url().scheme(), "http" | "https") {
                return attempt.error("Non-web redirect");
            }
            attempt.follow()
        }))
        .build()
        .map_err(|e| Error::new("extract", e))
}
pub fn fetch(client: &reqwest::blocking::Client, url: &str) -> Result<String> {
    let res = client
        .get(url)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| Error::new("extract", e))?;
    if res.content_length().is_some_and(|n| n > CAP) {
        return Err(Error::new("unsupported", "HTTP body exceeds limit"));
    }
    let mut bytes = Vec::new();
    res.take(CAP + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > CAP {
        return Err(Error::new("unsupported", "HTTP body exceeds limit"));
    }
    String::from_utf8(bytes)
        .map_err(|e| Error::new("quality", format!("Unsupported webpage encoding: {e}")))
}
#[cfg(feature = "browser")]
fn render(url: &str, host: Option<String>) -> Result<String> {
    use futures::StreamExt;
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| Error::new("unavailable", e))?
        .block_on(async {
            use chromiumoxide::{Browser, BrowserConfig};
            let config = BrowserConfig::builder()
                .chrome_executable(crate::process::binary("chromium"))
                .enable_request_intercept()
                .build()
                .map_err(|e| Error::new("unavailable", e))?;
            let (mut browser, mut handler) = Browser::launch(config)
                .await
                .map_err(|e| Error::new("unavailable", e))?;
            let task = tokio::spawn(async move { while let Some(_) = handler.next().await {} });
            let result = tokio::time::timeout(Duration::from_secs(30), async {
                use chromiumoxide::cdp::browser_protocol::{
                    fetch::{ContinueRequestParams, EventRequestPaused, FailRequestParams},
                    network::{ErrorReason, ResourceType},
                };
                let page = std::sync::Arc::new(
                    browser
                        .new_page("about:blank")
                        .await
                        .map_err(|e| Error::new("extract", e))?,
                );
                let mut requests = page
                    .event_listener::<EventRequestPaused>()
                    .await
                    .map_err(|e| Error::new("extract", e))?;
                let intercept_page = page.clone();
                let interception = tokio::spawn(async move {
                    while let Some(event) = requests.next().await {
                        let blocked = event.resource_type == ResourceType::Document
                            && host.as_ref().is_some_and(|h| {
                                Url::parse(&event.request.url)
                                    .ok()
                                    .and_then(|u| u.host_str().map(str::to_owned))
                                    .as_ref()
                                    != Some(h)
                            });
                        if blocked {
                            let _ = intercept_page
                                .execute(FailRequestParams::new(
                                    event.request_id.clone(),
                                    ErrorReason::BlockedByClient,
                                ))
                                .await;
                        } else {
                            let _ = intercept_page
                                .execute(ContinueRequestParams::new(event.request_id.clone()))
                                .await;
                        }
                    }
                });
                let result = async {
                    page.goto(url).await.map_err(|e| Error::new("extract", e))?;
                    let html = page.content().await.map_err(|e| Error::new("extract", e))?;
                    if html.len() as u64 > CAP {
                        return Err(Error::new(
                            "unsupported",
                            "Rendered HTML exceeds buffer limit",
                        ));
                    }
                    Ok(html)
                }
                .await;
                interception.abort();
                result
            })
            .await
            .map_err(|_| Error::new("timeout", "Chromium deadline"));
            let _ = tokio::time::timeout(Duration::from_secs(2), browser.close()).await;
            let _ = browser.kill().await;
            task.abort();
            result?
        })
}
#[cfg(not(feature = "browser"))]
fn render(_: &str, _: Option<String>) -> Result<String> {
    Err(Error::new("unavailable", "Chromium support not compiled"))
}
fn page(
    url: &str,
    client: &reqwest::blocking::Client,
    host: Option<String>,
) -> Result<(Extraction, Vec<String>)> {
    crate::event("progress", format!("Fetching {url}"));
    let html = fetch(client, url)?;
    crate::event(
        "progress",
        format!("Fetched {} bytes from {url}, parsing", html.len()),
    );
    // Single DOM parse: title, links, and body all come from one document.
    if let Some(result) = convert(&html)? {
        let (title, links, body) = result;
        return Ok((
            Extraction {
                fragments: vec![],
                stem: title.clone(),
                title,
                body,
                source: url.into(),
                engine: "Prism Web".into(),
                kind: "web".into(),
                warnings: vec![],
            },
            links,
        ));
    }
    // Thin content falls back to rendering; a second parse covers that HTML.
    crate::event(
        "progress",
        format!("Content thin, trying rendered page {url}"),
    );
    let html = render(url, host)?;
    let (title, links, body) =
        convert(&html)?.ok_or_else(|| Error::new("quality", "Insufficient webpage content"))?;
    Ok((
        Extraction {
            fragments: vec![],
            stem: title.clone(),
            title,
            body,
            source: url.into(),
            engine: "Prism Web".into(),
            kind: "web".into(),
            warnings: vec![],
        },
        links,
    ))
}
/// Parse once and return title, capped links, and Markdown body.
/// `Ok(None)` means the page is too thin (caller may try rendering).
fn convert(html: &str) -> Result<Option<(String, Vec<String>, String)>> {
    let doc = scraper::Html::parse_document(html);
    let title = doc
        .select(title_selector())
        .next()
        .map(|n| n.text().collect::<String>())
        .unwrap_or_else(|| "Web Page".into());
    let links = doc
        .select(link_selector())
        .take(MAX_LINKS_PER_PAGE)
        .filter_map(|n| n.value().attr("href").map(str::to_owned))
        .collect();
    let body = fragment_to_markdown(&truncate_bytes(content_html(&doc, html)));
    if crate::meaningful(&body) < 10 {
        return Ok(None);
    }
    Ok(Some((title, links, body)))
}
pub fn extract(url: &str) -> Result<Extraction> {
    Ok(page(url, &client(None)?, None)?.0)
}
pub fn canonical(base: &Url, link: &str) -> Option<Url> {
    let mut url = base.join(link).ok()?;
    url.set_fragment(None);
    (matches!(url.scheme(), "http" | "https") && url.host_str() == base.host_str()).then_some(url)
}
pub fn crawl(source: &str, max: usize) -> Result<Extraction> {
    let max = max.max(1);
    let start = Url::parse(source).map_err(|e| Error::new("input", e))?;
    let client = client(start.host_str().map(str::to_owned))?;
    let mut queue = VecDeque::from([start.clone()]);
    let mut seen = HashSet::from([start.to_string()]);
    let mut sections = Vec::new();
    let mut fragments = Vec::new();
    let mut attempted = 0;
    // Rounds of up to CRAWL_WORKERS concurrent fetches; results are joined
    // in discovery order so output stays deterministic BFS.
    while !queue.is_empty() && attempted < max {
        let take = (max - attempted).min(CRAWL_WORKERS).min(queue.len());
        let batch: Vec<Url> = queue.drain(..take).collect();
        for url in &batch {
            attempted += 1;
            crate::event("progress", format!("{attempted}/{max} Crawling {url}"));
        }
        let host = start.host_str().map(str::to_owned);
        let mut results = std::thread::scope(|scope| {
            batch
                .into_iter()
                .enumerate()
                .map(|(i, url)| {
                    let host = host.clone();
                    let client = client.clone();
                    let handle = scope.spawn(move || {
                        let result = page(url.as_str(), &client, host);
                        (i, url, result)
                    });
                    handle
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|handle| match handle.join() {
                    Ok(done) => done,
                    Err(_) => (
                        usize::MAX,
                        start.clone(),
                        Err(Error::new("extract", "Crawl worker panicked")),
                    ),
                })
                .collect::<Vec<_>>()
        });
        results.sort_by_key(|(i, _, _)| *i);
        for (_, url, result) in results {
            match result {
                Ok((e, links)) => {
                    let section = format!("## {}\n\nURL: {}\n\n{}", e.title, url, e.body);
                    fragments.push(crate::document_model::Fragment {
                        markdown: section.clone(),
                        location: Some(crate::document_model::Location {
                            url: Some(url.to_string()),
                            ..Default::default()
                        }),
                    });
                    sections.push(section);
                    for href in links {
                        if seen.len() >= max {
                            break;
                        }
                        if let Some(next) = canonical(&start, &href) {
                            if seen.insert(next.to_string()) {
                                queue.push_back(next);
                            }
                        }
                    }
                }
                Err(e) => crate::event("diagnostic", e),
            }
        }
    }
    if sections.is_empty() {
        return Err(Error::new("quality", "No crawl pages extracted"));
    }
    Ok(Extraction {
        fragments,
        title: "Extracted web content".into(),
        stem: "extracted_web_content".into(),
        source: source.into(),
        engine: "Prism Web".into(),
        kind: "crawl".into(),
        body: sections.join("\n\n---\n\n"),
        warnings: vec![],
    })
}

fn markdown_link_regex() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"\[([^\]]*)\]\([^)]*\)").unwrap())
}
fn bare_url_regex() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"https?://\S+").unwrap())
}
fn count_text_words(text: &str) -> usize {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
        .filter(|word| word.chars().any(|c| c.is_alphanumeric()))
        .count()
}
/// Cleaned prose word count for a Markdown document (link destinations and
/// markup punctuation are ignored).
pub fn page_word_count(markdown: &str) -> usize {
    let without_urls = bare_url_regex().replace_all(markdown, " ");
    let with_labels = markdown_link_regex().replace_all(&without_urls, "$1");
    count_text_words(&with_labels)
}
fn is_short_link_only_list_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || !trimmed.contains("](") {
        return false;
    }
    let labels_only = markdown_link_regex().replace_all(trimmed, "$1");
    let full_words = count_text_words(&labels_only);
    let without_links = markdown_link_regex().replace_all(trimmed, " ");
    let outside_words = count_text_words(&without_links);
    outside_words <= 2 && full_words <= 12
}
/// Fraction of non-empty lines that are short link-only list items.
pub fn link_list_ratio(markdown: &str) -> f64 {
    let mut total = 0usize;
    let mut link_lines = 0usize;
    for line in markdown.lines() {
        if line.trim().is_empty() {
            continue;
        }
        total += 1;
        if is_short_link_only_list_line(line) {
            link_lines += 1;
        }
    }
    if total == 0 {
        0.0
    } else {
        link_lines as f64 / total as f64
    }
}
/// Minimum meaningful content gate: enough cleaned prose and not a directory or
/// index page dominated by short link-only list lines.
pub fn is_meaningful_page(markdown: &str) -> bool {
    page_word_count(markdown) >= MIN_CRAWL_WORDS
        && link_list_ratio(markdown) <= MAX_LINK_LIST_RATIO
}
pub fn is_tracking_param(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.starts_with("utm_")
        || matches!(
            lower.as_str(),
            "fbclid"
                | "gclid"
                | "dclid"
                | "msclkid"
                | "mc_cid"
                | "mc_eid"
                | "igshid"
                | "yclid"
                | "_hsenc"
                | "_hsmi"
                | "ref"
                | "ref_src"
                | "si"
                | "mkt_tok"
        )
}
fn strip_tracking(mut url: Url) -> Url {
    url.set_fragment(None);
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(key, _)| !is_tracking_param(key))
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    let had_query = url.query().is_some();
    if had_query {
        url.set_query(None);
        if !pairs.is_empty() {
            let mut query = url.query_pairs_mut();
            for (key, value) in pairs {
                query.append_pair(&key, &value);
            }
        }
    }
    url
}
fn same_host_url(base: &Url, raw: &str) -> Option<Url> {
    let url = base.join(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str() != base.host_str() {
        return None;
    }
    Some(strip_tracking(url))
}
const BLOCKED_PATH_SEGMENTS: &[&str] = &[
    "login", "signin", "sign-in", "logout", "signout", "signup", "sign-up", "register",
    "privacy", "terms", "tos", "legal", "cookie", "cookies", "pricing", "cart", "checkout",
    "search", "tag", "tags", "author", "wp-admin", "wp-login", "account", "auth",
];
const BLOCKED_EXTENSIONS: &[&str] = &[
    "css", "js", "mjs", "map", "svg", "zip", "gz", "tar", "ico", "woff", "woff2", "ttf",
    "eot", "png", "jpg", "jpeg", "gif", "webp", "bmp", "pdf", "mp3", "mp4", "webm", "mov",
    "avi", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "xml", "json", "rss", "atom", "exe",
    "dmg", "iso",
];
/// True when a same-host URL is a plausible content page (not auth/account/
/// legal/cart/search/archive chrome and not a binary or asset).
pub fn is_crawl_candidate(url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let path = url.path().to_ascii_lowercase();
    for segment in path.split('/').filter(|segment| !segment.is_empty()) {
        if BLOCKED_PATH_SEGMENTS.iter().any(|keyword| {
            segment == *keyword
                || segment.starts_with(&format!("{keyword}-"))
                || segment.starts_with(&format!("{keyword}_"))
                || segment.starts_with(&format!("{keyword}."))
        }) {
            return false;
        }
    }
    let last = path.rsplit('/').next().unwrap_or("");
    if let Some((_, ext)) = last.rsplit_once('.') {
        if BLOCKED_EXTENSIONS.contains(&ext) || ext.starts_with("woff") {
            return false;
        }
    }
    true
}
/// Resolves a raw href against `base`, requires same host + HTTP(S), strips
/// fragments/tracking params, then applies the candidate path/asset filter.
pub fn filter_candidate_url(base: &Url, raw: &str) -> Option<Url> {
    let url = same_host_url(base, raw)?;
    is_crawl_candidate(&url).then_some(url)
}
/// Extracts candidate links primarily from `<main>`/`<article>` content
/// subtrees, falling back to the body with chrome removed when sparse.
pub fn extract_candidate_links(html: &str, base: &Url) -> Vec<Url> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let doc = scraper::Html::parse_document(html);
    for root in doc.select(main_selector()) {
        for anchor in root.select(link_selector()) {
            if let Some(href) = anchor.value().attr("href") {
                if let Some(url) = same_host_url(base, href) {
                    if seen.insert(url.to_string()) {
                        out.push(url);
                    }
                }
            }
        }
    }
    if out.len() < 2 {
        let mut fallback = scraper::Html::parse_document(html);
        let ids = fallback
            .select(remove_selector())
            .map(|node| node.id())
            .collect::<Vec<_>>();
        for id in ids {
            if let Some(mut node) = fallback.tree.get_mut(id) {
                node.detach();
            }
        }
        // `Html::select` walks every arena node, including detached ones; the
        // root element's subtree reflects the chrome-free document.
        for anchor in fallback.root_element().select(link_selector()) {
            if let Some(href) = anchor.value().attr("href") {
                if let Some(url) = same_host_url(base, href) {
                    if seen.insert(url.to_string()) {
                        out.push(url);
                    }
                }
            }
        }
    }
    out
}
pub fn extract_document_parts(html: &str) -> (String, String) {
    let doc = scraper::Html::parse_document(html);
    let title = doc
        .select(title_selector())
        .next()
        .map(|node| node.text().collect::<String>())
        .map(|title| title.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| "Web Page".into());
    let body = fragment_to_markdown(&truncate_bytes(content_html(&doc, html)));
    (title, body)
}
const STOPWORDS: &[&str] = &[
    "the", "and", "for", "are", "but", "not", "you", "all", "any", "can", "had", "her", "was",
    "one", "our", "out", "his", "has", "how", "its", "may", "new", "now", "old", "see", "two",
    "way", "who", "did", "get", "let", "put", "say", "she", "too", "use", "with", "that", "this",
    "from", "they", "will", "would", "there", "their", "what", "about", "which", "when", "were",
    "been", "have", "into", "more", "also", "than", "them", "then", "some", "such", "only",
    "over", "very", "just", "your", "youre", "here", "each", "most", "other", "these", "those",
];
fn tokenize(text: &str) -> Vec<String> {
    let without_urls = bare_url_regex().replace_all(text, " ");
    let with_labels = markdown_link_regex().replace_all(&without_urls, "$1");
    let mut tokens = Vec::new();
    for raw in with_labels.split(|c: char| !c.is_alphanumeric()) {
        if raw.is_empty() {
            continue;
        }
        let lower = raw.to_lowercase();
        if lower.chars().count() >= 2 && !STOPWORDS.contains(&lower.as_str()) {
            tokens.push(lower);
        }
    }
    tokens
}
fn tfidf_vector(tokens: &[String], idf: &HashMap<String, f32>) -> HashMap<String, f32> {
    let mut counts: HashMap<String, f32> = HashMap::new();
    for token in tokens {
        *counts.entry(token.clone()).or_insert(0.0) += 1.0;
    }
    let total = tokens.len().max(1) as f32;
    let mut vector: HashMap<String, f32> = counts
        .into_iter()
        .map(|(token, count)| {
            let weight = (count / total) * idf.get(&token).copied().unwrap_or(1.0);
            (token, weight)
        })
        .collect();
    let norm = vector.values().map(|value| value * value).sum::<f32>().sqrt();
    if norm > f32::EPSILON {
        for value in vector.values_mut() {
            *value /= norm;
        }
    }
    vector
}
/// TF-IDF cosine similarities between a seed document and candidate documents,
/// computed against the shared corpus `[seed, ..candidates]`.
pub fn tfidf_similarities(seed: &str, candidates: &[&str]) -> Vec<f32> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let mut docs: Vec<Vec<String>> = Vec::with_capacity(candidates.len() + 1);
    docs.push(tokenize(seed));
    for candidate in candidates {
        docs.push(tokenize(candidate));
    }
    let n = docs.len() as f32;
    let mut df: HashMap<String, usize> = HashMap::new();
    for doc in &docs {
        let unique: HashSet<&String> = doc.iter().collect();
        for token in unique {
            *df.entry(token.clone()).or_insert(0) += 1;
        }
    }
    let idf: HashMap<String, f32> = df
        .into_iter()
        .map(|(token, count)| {
            let value = ((1.0 + n) / (1.0 + count as f32)).ln() + 1.0;
            (token, value)
        })
        .collect();
    let seed_vector = tfidf_vector(&docs[0], &idf);
    docs.iter()
        .skip(1)
        .map(|doc| {
            let vector = tfidf_vector(doc, &idf);
            let (small, large) = if seed_vector.len() <= vector.len() {
                (&seed_vector, &vector)
            } else {
                (&vector, &seed_vector)
            };
            small
                .iter()
                .filter_map(|(token, weight)| large.get(token).map(|other| weight * other))
                .sum::<f32>()
                .clamp(0.0, 1.0)
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct CrawlPage {
    pub url: String,
    pub title: String,
    pub markdown: String,
    pub score: f32,
}

/// Discovers same-host sub-links from `seed_html`, fetches bounded candidates
/// concurrently, rejects thin/link-list pages, and ranks the rest with the
/// deterministic TF-IDF fallback. The desktop app layers chunked
/// `embeddinggemma-300m` semantic scoring over the same candidate pipeline when
/// the model is ready.
pub fn discover_meaningful_sublinks(
    seed_url: &str,
    seed_html: &str,
    max_sublinks: usize,
) -> Result<Vec<CrawlPage>> {
    let max_sublinks = max_sublinks.clamp(1, 30);
    let seed = Url::parse(seed_url).map_err(|e| Error::new("input", e))?;
    let (seed_title, seed_markdown) = extract_document_parts(seed_html);
    let seed_canonical = strip_tracking(seed.clone());
    let mut seen = HashSet::new();
    let mut urls = Vec::new();
    for link in extract_candidate_links(seed_html, &seed) {
        if link == seed_canonical || !is_crawl_candidate(&link) {
            continue;
        }
        if seen.insert(link.to_string()) {
            urls.push(link);
        }
    }
    let fetch_cap = max_sublinks.saturating_mul(3).min(45);
    urls.truncate(fetch_cap);
    if urls.is_empty() {
        return Ok(Vec::new());
    }
    let client = client_with_timeout(seed.host_str().map(str::to_owned), SUBLINK_PAGE_TIMEOUT_SECS)?;
    let mut pages: Vec<(Url, String, String)> = Vec::new();
    for batch in urls.chunks(SUBLINK_FETCH_WORKERS) {
        let mut results: Vec<(usize, Result<(String, String)>)> = std::thread::scope(|scope| {
            let handles: Vec<_> = batch
                .iter()
                .enumerate()
                .map(|(index, url)| {
                    let client = client.clone();
                    let url = url.clone();
                    scope.spawn(move || {
                        let result = fetch(&client, url.as_str()).map(|html| extract_document_parts(&html));
                        (index, result)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| match handle.join() {
                    Ok(done) => done,
                    Err(_) => (
                        usize::MAX,
                        Err(Error::new("extract", "Sub-link worker panicked")),
                    ),
                })
                .collect()
        });
        results.sort_by_key(|(index, _)| *index);
        for (index, result) in results {
            let Some(url) = batch.get(index) else {
                continue;
            };
            match result {
                Ok((title, markdown)) => {
                    if is_meaningful_page(&markdown) {
                        pages.push((url.clone(), title, markdown));
                    }
                }
                Err(error) => crate::event(
                    "diagnostic",
                    format!("Sub-link fetch failed for {url}: {error}"),
                ),
            }
        }
    }
    if pages.is_empty() {
        return Ok(Vec::new());
    }
    let seed_text = format!("{seed_title}\n{seed_markdown}");
    let texts: Vec<&str> = pages.iter().map(|(_, _, markdown)| markdown.as_str()).collect();
    let scores = tfidf_similarities(&seed_text, &texts);
    let mut ranked: Vec<CrawlPage> = pages
        .into_iter()
        .zip(scores)
        .filter_map(|((url, title, markdown), score)| {
            (score >= TFIDF_SIMILARITY_THRESHOLD).then_some(CrawlPage {
                url: url.to_string(),
                title,
                markdown,
                score,
            })
        })
        .collect();
    ranked.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.url.cmp(&b.url)));
    ranked.truncate(max_sublinks);
    Ok(ranked)
}

/// Single-source webpage extraction with `webCrawlScope: sublinks` using the
/// TF-IDF fallback ranker (native ingest worker path).
pub fn extract_with_sublinks(source: &str, max_sublinks: usize) -> Result<Extraction> {
    let seed = Url::parse(source).map_err(|e| Error::new("input", e))?;
    let client = client(seed.host_str().map(str::to_owned))?;
    crate::event("progress", format!("Fetching {source}"));
    let html = fetch(&client, source)?;
    let (title, markdown) = extract_document_parts(&html);
    if crate::meaningful(&markdown) < 10 {
        return Err(Error::new("quality", "Insufficient webpage content"));
    }
    let pages = discover_meaningful_sublinks(source, &html, max_sublinks)?;
    let mut fragments = Vec::new();
    let mut sections = Vec::new();
    fragments.push(crate::document_model::Fragment {
        markdown: markdown.clone(),
        location: Some(crate::document_model::Location {
            url: Some(source.to_string()),
            ..Default::default()
        }),
    });
    sections.push(markdown);
    for page in pages {
        let section = format!("## {}\n\nURL: {}\n\n{}", page.title, page.url, page.markdown);
        fragments.push(crate::document_model::Fragment {
            markdown: section.clone(),
            location: Some(crate::document_model::Location {
                url: Some(page.url.clone()),
                ..Default::default()
            }),
        });
        sections.push(section);
    }
    Ok(Extraction {
        fragments,
        title: title.clone(),
        stem: title,
        source: source.into(),
        engine: "Prism Web".into(),
        kind: "web".into(),
        body: sections.join("\n\n---\n\n"),
        warnings: vec![],
    })
}
