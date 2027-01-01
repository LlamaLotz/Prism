//! Search services. Two hosted ones that allow keyless use over MCP (Parallel
//! and Exa), the user's own SearXNG server, OpenAlex and Wikipedia; the old
//! search pages only when all of those gave nothing. A service that refuses is
//! left alone, never worked around.
use crate::knowledge::provider_limits::{classify, Fault};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::{mpsc, Semaphore};

const MAX_BODY: usize = 4 * 1024 * 1024;
const MAX_EXCERPTS: usize = 6;
const MAX_EXCERPT_CHARS: usize = 4_000;
/// A stated wait longer than this is not sat out.
const LONGEST_PAUSE: Duration = Duration::from_secs(6);
const SHORT_PAUSE: Duration = Duration::from_millis(1_500);
/// Once some results are in, how long the next ones are waited for.
const STRAGGLER: Duration = Duration::from_secs(4);

#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct Hit {
    pub title: String,
    pub url: String,
    pub published: Option<String>,
    pub passages: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Web,
    News,
    Scholarly,
    Reference,
}

#[derive(Clone, Debug)]
pub(crate) struct Query {
    pub text: String,
    pub kind: Kind,
}

pub(crate) trait SearchProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn request(&self, client: &reqwest::Client, query: &str, objective: &str) -> reqwest::RequestBuilder;
    fn parse(&self, body: &str) -> Result<Vec<Hit>, String>;
}

fn agent() -> String {
    static VERSION: OnceLock<String> = OnceLock::new();
    let version = VERSION.get_or_init(|| {
        serde_json::from_str::<Value>(include_str!("../../../tauri.conf.json"))
            .ok()
            .and_then(|config| config["version"].as_str().map(str::to_owned))
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").into())
    });
    format!("Prism/{version}")
}

pub(crate) fn shared_client() -> reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .user_agent(agent())
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::limited(3))
                .build()
                .expect("Rustls HTTP client initialization")
        })
        .clone()
}

// ---------------------------------------------------------------------------
// Cleaning of untrusted text
// ---------------------------------------------------------------------------

fn invisible(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// Drops control characters and invisible direction marks; newlines stay.
pub(crate) fn clean_text(text: &str, limit: usize) -> String {
    text.chars()
        .map(|c| if c == '\t' { ' ' } else { c })
        .filter(|&c| c == '\n' || !invisible(c))
        .take(limit)
        .collect::<String>()
        .trim()
        .to_string()
}

pub(crate) fn clean_line(text: &str, limit: usize) -> String {
    let spaced: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    clean_text(&spaced.split_whitespace().collect::<Vec<_>>().join(" "), limit)
}

/// An http(s) address without credentials, or nothing.
pub(crate) fn clean_url(raw: &str) -> Option<String> {
    let url = reqwest::Url::parse(raw.trim()).ok()?;
    let acceptable = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.as_str().len() <= 2_000;
    acceptable.then(|| url.to_string())
}

pub(crate) fn clean_date(raw: &str) -> Option<String> {
    let date = raw.trim().get(..10)?;
    chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .ok()
        .map(|_| date.to_string())
}

fn pattern(cell: &'static OnceLock<regex::Regex>, source: &str) -> &'static regex::Regex {
    cell.get_or_init(|| regex::Regex::new(source).expect("valid pattern"))
}

macro_rules! re {
    ($source:expr) => {{
        static CELL: OnceLock<regex::Regex> = OnceLock::new();
        pattern(&CELL, $source)
    }};
}

/// Takes the HTML out of provider text: reference markers and real tags go and
/// entities are decoded. "x < 5", "a<b", Markdown and code stay as written.
pub(crate) fn strip_markup(text: &str) -> String {
    let code = re!(r"(?s)```.*?```|`[^`\n]*`");
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for span in code.find_iter(text) {
        strip_part(&text[from..span.start()], &mut out);
        out.push_str(span.as_str());
        from = span.end();
    }
    strip_part(&text[from..], &mut out);
    out
}

/// A raised number after a word or a space is a reference; after a figure or a
/// symbol such as "m" or "x" it is a power.
fn drop_references(text: &str) -> String {
    let raised = re!(r"(?is)<sup(?:\s[^<>]*)?>(.*?)</sup\s*>");
    let inner_tag = re!(r"<[^<>]*>");
    let marker = re!(r"^[\[(]?\s*\d{0,3}(?:\s*[,\x{2013}-]\s*\d{1,3})*\s*[\])]?$");
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for found in raised.captures_iter(text) {
        let whole = found.get(0).expect("the match");
        out.push_str(&text[from..whole.start()]);
        from = whole.end();
        let letters = out.chars().rev().take_while(|c| c.is_alphabetic()).count();
        let after_symbol = out.ends_with(|c: char| c.is_alphanumeric()) && letters < 3;
        if after_symbol || !marker.is_match(inner_tag.replace_all(&found[1], "").trim()) {
            out.push_str(whole.as_str());
            continue;
        }
        let rest = &text[from..];
        if rest.trim_start().starts_with([',', '.', ';', ':', ')']) {
            out.truncate(out.trim_end().len());
            from += rest.len() - rest.trim_start().len();
        } else if out.ends_with(' ') && rest.starts_with(' ') {
            from += 1;
        }
    }
    out.push_str(&text[from..]);
    out
}

fn strip_part(text: &str, out: &mut String) {
    let hidden = re!(r"(?is)<!--.*?-->|<script\b[^<>]*>.*?</script\s*>|<style\b[^<>]*>.*?</style\s*>");
    // Attributes need a value, so that "a<b and c>d" is not a tag.
    let tag = re!(
        r#"(?i)</?(a|abbr|article|aside|b|bdi|blockquote|br|button|caption|center|cite|code|dd|del|details|dfn|div|dl|dt|em|figcaption|figure|font|footer|h[1-6]|header|hr|i|iframe|img|ins|kbd|label|li|main|mark|nav|noscript|ol|p|pre|q|s|samp|section|small|span|strong|sub|summary|sup|svg|table|tbody|td|tfoot|th|thead|time|tr|u|ul|var|wbr|jats:[a-z-]+|mml:[a-z]+)(?:\s+[a-z_:][\w:.-]*\s*=\s*(?:"[^"]*"|'[^']*'|[^\s"'<>=`]+))*\s*/?>"#
    );
    let entity = re!(r"&(?:#\d{1,7}|#[xX][0-9a-fA-F]{1,6}|[A-Za-z][A-Za-z0-9]{1,31});");
    let text = hidden.replace_all(text, " ");
    let text = drop_references(&text);
    let text = tag.replace_all(&text, |found: &regex::Captures| {
        let name = found[1].to_ascii_lowercase();
        let inline = matches!(
            name.as_str(),
            "a" | "abbr" | "b" | "bdi" | "cite" | "code" | "del" | "dfn" | "em" | "font" | "i" | "ins" | "kbd" | "mark" | "q" | "s"
                | "samp" | "small" | "span" | "strong" | "sub" | "sup" | "u" | "var" | "wbr"
        ) || name.contains(':');
        if inline { "" } else { " " }
    });
    out.push_str(&entity.replace_all(&text, |found: &regex::Captures| {
        scraper::Html::parse_fragment(&found[0])
            .root_element()
            .text()
            .collect::<String>()
            .replace('\u{a0}', " ")
    }));
}

fn hit(title: &str, url: &str, published: Option<&str>, passages: Vec<String>) -> Option<Hit> {
    let url = clean_url(url)?;
    let mut title = clean_line(&strip_markup(title), 300);
    if title.is_empty() {
        title = super::dedupe::domain(&url);
    }
    let passages = passages
        .iter()
        .map(|passage| clean_text(&strip_markup(passage), MAX_EXCERPT_CHARS))
        .filter(|passage| !passage.is_empty())
        .take(MAX_EXCERPTS)
        .collect();
    Some(Hit {
        title,
        url,
        published: published.and_then(clean_date),
        passages,
    })
}

// ---------------------------------------------------------------------------
// Parallel and Exa (MCP over streamable HTTP)
// ---------------------------------------------------------------------------

fn mcp_request(client: &reqwest::Client, url: &str, tool: &str, arguments: Value) -> reqwest::RequestBuilder {
    client
        .post(url)
        .header(reqwest::header::ACCEPT, "application/json, text/event-stream")
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":arguments}}))
}

/// The text blocks of a tool reply, sent as plain JSON or as `data:` lines.
fn mcp_texts(body: &str) -> Result<Vec<String>, String> {
    let trimmed = body.trim_start();
    let message = if trimmed.starts_with('{') {
        serde_json::from_str::<Value>(trimmed).ok()
    } else {
        body.lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
            .find(|value| value.get("result").is_some() || value.get("error").is_some())
    }
    .ok_or("The reply could not be read")?;
    if message.get("error").is_some() || message["result"]["isError"].as_bool() == Some(true) {
        return Err("The service reported an error".into());
    }
    let content = message["result"]["content"]
        .as_array()
        .ok_or("The reply had no content")?;
    Ok(content
        .iter()
        .filter_map(|block| block["text"].as_str().map(str::to_owned))
        .collect())
}

pub(crate) struct Parallel {
    pub url: String,
}

impl SearchProvider for Parallel {
    fn name(&self) -> &'static str {
        "Parallel"
    }
    fn request(&self, client: &reqwest::Client, query: &str, objective: &str) -> reqwest::RequestBuilder {
        mcp_request(client, &self.url, "web_search", json!({"objective": objective, "search_queries": [query]}))
    }
    fn parse(&self, body: &str) -> Result<Vec<Hit>, String> {
        let mut hits = Vec::new();
        for text in mcp_texts(body)? {
            let value: Value = serde_json::from_str(&text).map_err(|_| "The reply could not be read")?;
            for item in value["results"].as_array().into_iter().flatten() {
                let passages = item["excerpts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|excerpt| excerpt.as_str().map(str::to_owned))
                    .collect();
                hits.extend(hit(
                    item["title"].as_str().unwrap_or_default(),
                    item["url"].as_str().unwrap_or_default(),
                    item["publish_date"].as_str(),
                    passages,
                ));
            }
        }
        Ok(hits)
    }
}

pub(crate) struct Exa {
    pub url: String,
    pub key: Option<String>,
    pub results: usize,
}

/// Blocks of `Title:`, `URL:`, `Published:`, `Author:`, `Highlights:`.
fn exa_blocks(text: &str) -> Vec<Hit> {
    let lines: Vec<&str> = text.lines().collect();
    let starts: Vec<usize> = (0..lines.len())
        .filter(|&i| {
            lines[i].starts_with("Title:") && lines.get(i + 1).is_some_and(|next| next.starts_with("URL:"))
        })
        .collect();
    let mut hits = Vec::new();
    for (index, &start) in starts.iter().enumerate() {
        let end = starts.get(index + 1).copied().unwrap_or(lines.len());
        let block = &lines[start..end];
        let field = |name: &str| {
            block
                .iter()
                .take(6)
                .find_map(|line| line.strip_prefix(name))
                .map(str::trim)
        };
        let body = block
            .iter()
            .position(|line| line.starts_with("Highlights:") || line.starts_with("Text:"));
        let mut passages = vec![String::new()];
        if let Some(at) = body {
            let first = block[at].split_once(':').map_or("", |(_, rest)| rest.trim());
            for line in std::iter::once(first).chain(block[at + 1..].iter().copied()) {
                if matches!(line.trim(), "---" | "..." | "[...]" | "…") {
                    passages.push(String::new());
                } else if let Some(last) = passages.last_mut() {
                    last.push_str(line);
                    last.push('\n');
                }
            }
        }
        passages.retain(|passage| !passage.trim().is_empty());
        hits.extend(hit(
            field("Title:").unwrap_or_default(),
            field("URL:").unwrap_or_default(),
            field("Published:"),
            passages,
        ));
    }
    hits
}

impl SearchProvider for Exa {
    fn name(&self) -> &'static str {
        "Exa"
    }
    fn request(&self, client: &reqwest::Client, query: &str, _objective: &str) -> reqwest::RequestBuilder {
        let arguments = json!({"query": query, "numResults": self.results});
        let request = mcp_request(client, &self.url, "web_search_exa", arguments);
        match &self.key {
            Some(key) => request.header("x-api-key", key),
            None => request,
        }
    }
    fn parse(&self, body: &str) -> Result<Vec<Hit>, String> {
        Ok(mcp_texts(body)?.iter().flat_map(|text| exa_blocks(text)).collect())
    }
}

// ---------------------------------------------------------------------------
// SearXNG, OpenAlex, Wikipedia
// ---------------------------------------------------------------------------

pub(crate) struct Searxng {
    pub base: String,
}

impl SearchProvider for Searxng {
    fn name(&self) -> &'static str {
        "your SearXNG server"
    }
    fn request(&self, client: &reqwest::Client, query: &str, _objective: &str) -> reqwest::RequestBuilder {
        client.get(format!(
            "{}/search?q={}&format=json",
            self.base.trim_end_matches('/'),
            urlencoding::encode(query)
        ))
    }
    fn parse(&self, body: &str) -> Result<Vec<Hit>, String> {
        let value: Value = serde_json::from_str(body).map_err(|_| "The reply was not JSON")?;
        let results = value["results"].as_array().ok_or("The reply had no results")?;
        Ok(results
            .iter()
            .filter_map(|item| {
                hit(
                    item["title"].as_str()?,
                    item["url"].as_str()?,
                    item["publishedDate"].as_str(),
                    item["content"].as_str().map(str::to_owned).into_iter().collect(),
                )
            })
            .take(20)
            .collect())
    }
}

pub(crate) struct OpenAlex {
    pub url: String,
}

fn abstract_text(index: &Value) -> String {
    let mut words: Vec<(u64, &str)> = Vec::new();
    for (word, positions) in index.as_object().into_iter().flatten() {
        for position in positions.as_array().into_iter().flatten().filter_map(Value::as_u64) {
            if position < 600 {
                words.push((position, word));
            }
        }
    }
    words.sort_unstable();
    words.into_iter().map(|(_, word)| word).collect::<Vec<_>>().join(" ")
}

impl SearchProvider for OpenAlex {
    fn name(&self) -> &'static str {
        "OpenAlex"
    }
    fn request(&self, client: &reqwest::Client, query: &str, _objective: &str) -> reqwest::RequestBuilder {
        client.get(format!(
            "{}/works?search={}&per-page=10&select=display_name,doi,publication_date,primary_location,abstract_inverted_index",
            self.url,
            urlencoding::encode(query)
        ))
    }
    fn parse(&self, body: &str) -> Result<Vec<Hit>, String> {
        let value: Value = serde_json::from_str(body).map_err(|_| "The reply could not be read")?;
        let results = value["results"].as_array().ok_or("The reply had no results")?;
        Ok(results
            .iter()
            .filter_map(|work| {
                let url = work["primary_location"]["landing_page_url"]
                    .as_str()
                    .or_else(|| work["doi"].as_str())?;
                hit(
                    work["display_name"].as_str()?,
                    url,
                    work["publication_date"].as_str(),
                    vec![abstract_text(&work["abstract_inverted_index"])],
                )
            })
            .collect())
    }
}

pub(crate) struct Wikipedia {
    pub url: String,
}

impl SearchProvider for Wikipedia {
    fn name(&self) -> &'static str {
        "Wikipedia"
    }
    fn request(&self, client: &reqwest::Client, query: &str, _objective: &str) -> reqwest::RequestBuilder {
        client.get(format!(
            "{}/w/api.php?action=query&generator=search&gsrsearch={}&gsrlimit=5&prop=extracts&exintro=1&explaintext=1&exlimit=5&format=json&utf8=1",
            self.url,
            urlencoding::encode(query)
        ))
    }
    fn parse(&self, body: &str) -> Result<Vec<Hit>, String> {
        let value: Value = serde_json::from_str(body).map_err(|_| "The reply could not be read")?;
        let mut pages: Vec<&Value> = value["query"]["pages"]
            .as_object()
            .map(|pages| pages.values().collect())
            .unwrap_or_default();
        pages.sort_by_key(|page| page["index"].as_i64().unwrap_or(i64::MAX));
        Ok(pages
            .into_iter()
            .filter_map(|page| {
                let title = page["title"].as_str()?;
                let url = format!(
                    "https://en.wikipedia.org/wiki/{}",
                    urlencoding::encode(&title.replace(' ', "_"))
                );
                let extract = page["extract"].as_str().unwrap_or_default();
                hit(title, &url, None, vec![extract.to_string()])
            })
            .collect())
    }
}

// ---------------------------------------------------------------------------
// Old search pages, used only when everything else gave nothing
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub(crate) enum Page {
    DuckDuckGoLite,
    DuckDuckGo,
    Brave,
}

pub(crate) struct SearchPage {
    pub page: Page,
    pub url: String,
}

impl SearchProvider for SearchPage {
    fn name(&self) -> &'static str {
        match self.page {
            Page::DuckDuckGoLite | Page::DuckDuckGo => "DuckDuckGo",
            Page::Brave => "Brave Search",
        }
    }
    fn request(&self, client: &reqwest::Client, query: &str, _objective: &str) -> reqwest::RequestBuilder {
        client.get(format!("{}?q={}", self.url, urlencoding::encode(query)))
    }
    fn parse(&self, body: &str) -> Result<Vec<Hit>, String> {
        let rows = match self.page {
            Page::DuckDuckGoLite => crate::search::parse_duckduckgo_lite(body),
            Page::DuckDuckGo => crate::search::parse_duckduckgo(body),
            Page::Brave => crate::search::parse_brave(body),
        };
        Ok(rows
            .into_iter()
            .filter_map(|row| hit(&row.title, &row.url, None, vec![row.snippet]))
            .collect())
    }
}

// ---------------------------------------------------------------------------
// One run's view of the services
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Down {
    Busy,
    Unreachable,
    Refused,
}

#[derive(Default)]
struct Health {
    down: Option<Down>,
    /// The one short pause a service gets has been used.
    paused: bool,
    resume_at: Option<Instant>,
    next_start: Option<Instant>,
    failures: u32,
    answered: u32,
    last_fault: Option<Down>,
}

struct Lane {
    provider: Box<dyn SearchProvider>,
    slots: Semaphore,
    spacing: Duration,
    health: Mutex<Health>,
}

impl Lane {
    fn new(provider: impl SearchProvider + 'static, at_once: usize, spacing: Duration) -> Arc<Self> {
        Arc::new(Self {
            provider: Box::new(provider),
            slots: Semaphore::new(at_once),
            spacing,
            health: Mutex::default(),
        })
    }

    fn health(&self) -> std::sync::MutexGuard<'_, Health> {
        self.health.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Two faults in a row rest the service.
    fn fault(&self, fault: Down) {
        let mut health = self.health();
        health.failures += 1;
        health.last_fault = Some(fault);
        if health.failures >= 2 {
            health.down = Some(fault);
        }
    }

    /// Whether and until when to wait before asking again after a refusal.
    fn refused(&self, sent: Instant, wait: Option<Duration>) -> Option<Instant> {
        let mut health = self.health();
        // Refusals of requests sent before a pause ended count once.
        if let (Some(_), Some(until)) = (wait, health.resume_at) {
            if sent < until && health.down.is_none() {
                return Some(until);
            }
        }
        match wait {
            Some(wait) if !health.paused && wait <= LONGEST_PAUSE => {
                health.paused = true;
                let until = Instant::now() + wait;
                health.resume_at = Some(until);
                Some(until)
            }
            _ => {
                health.down = Some(Down::Busy);
                None
            }
        }
    }

    async fn search(&self, client: &reqwest::Client, query: &str, objective: &str) -> Option<Vec<Hit>> {
        let _slot = self.slots.acquire().await.ok()?;
        let start = {
            let mut health = self.health();
            let mut at = Instant::now();
            for later in [health.next_start, health.resume_at].into_iter().flatten() {
                at = at.max(later);
            }
            health.next_start = Some(at + self.spacing);
            at
        };
        tokio::time::sleep(start.saturating_duration_since(Instant::now())).await;
        loop {
            if self.health().down.is_some() {
                return None;
            }
            let sent = Instant::now();
            let Ok(mut response) = self.provider.request(client, query, objective).send().await else {
                self.fault(Down::Unreachable);
                return None;
            };
            let status = response.status();
            if !status.is_success() {
                let headers = response.headers().clone();
                let body = response.text().await.unwrap_or_default();
                let wait = match classify(status.as_u16(), &headers, &body, SystemTime::now()) {
                    Fault::Short { wait, .. } => Some(wait.unwrap_or(SHORT_PAUSE)),
                    Fault::Temporary { wait: Some(wait) } => Some(wait),
                    Fault::Daily { .. } | Fault::Credit => None,
                    _ => {
                        self.fault(if matches!(status.as_u16(), 401 | 403) {
                            Down::Refused
                        } else {
                            Down::Unreachable
                        });
                        return None;
                    }
                };
                let until = self.refused(sent, wait)?;
                tokio::time::sleep(until.saturating_duration_since(Instant::now())).await;
                continue;
            }
            let mut body = Vec::new();
            loop {
                match response.chunk().await {
                    Ok(Some(chunk)) if body.len() + chunk.len() <= MAX_BODY => body.extend_from_slice(&chunk),
                    Ok(None) => break,
                    _ => {
                        self.fault(Down::Unreachable);
                        return None;
                    }
                }
            }
            let Ok(hits) = self.provider.parse(&String::from_utf8_lossy(&body)) else {
                self.fault(Down::Unreachable);
                return None;
            };
            let mut health = self.health();
            health.failures = 0;
            health.answered += 1;
            return Some(hits);
        }
    }
}

/// Where the services are. Tests point these at local fakes.
#[derive(Clone)]
pub(crate) struct Endpoints {
    pub parallel: String,
    pub exa: String,
    pub openalex: String,
    pub wikipedia: String,
    pub searxng: Option<String>,
    pub pages: Vec<(Page, String)>,
}

impl Endpoints {
    pub fn public(searxng: &str) -> Self {
        Self {
            parallel: "https://search.parallel.ai/mcp".into(),
            exa: "https://mcp.exa.ai/mcp".into(),
            openalex: "https://api.openalex.org".into(),
            wikipedia: "https://en.wikipedia.org".into(),
            searxng: clean_url(searxng),
            pages: vec![
                (Page::DuckDuckGoLite, "https://lite.duckduckgo.com/lite/".into()),
                (Page::DuckDuckGo, "https://html.duckduckgo.com/html/".into()),
                (Page::Brave, "https://search.brave.com/search".into()),
            ],
        }
    }
}

/// The names shown when consent is asked.
pub(crate) fn destinations(searxng: &str) -> String {
    let own = clean_url(searxng)
        .map(|url| format!(", your SearXNG server ({url})"))
        .unwrap_or_default();
    format!("Exa, Parallel, OpenAlex, Wikipedia{own}; DuckDuckGo and Brave Search only if these find nothing")
}

pub(crate) struct Batch {
    pub hits: Vec<Hit>,
}

/// Searches under way. Dropping it stops them.
pub(crate) struct Round {
    receiver: mpsc::UnboundedReceiver<Batch>,
    handles: Vec<tauri::async_runtime::JoinHandle<()>>,
    heard: Option<tokio::time::Instant>,
}

impl Round {
    /// The next results. One slow service does not hold the others back: the
    /// round ends when nothing has come for `STRAGGLER` after the last.
    pub async fn next(&mut self) -> Option<Batch> {
        let batch = match self.heard {
            None => self.receiver.recv().await,
            Some(at) => tokio::time::timeout_at(at + STRAGGLER, self.receiver.recv())
                .await
                .ok()
                .flatten(),
        };
        if batch.as_ref().is_some_and(|batch| !batch.hits.is_empty()) {
            self.heard = Some(tokio::time::Instant::now());
        }
        batch
    }
}

impl Drop for Round {
    fn drop(&mut self) {
        for handle in &self.handles {
            handle.abort();
        }
    }
}

pub(crate) struct Services {
    primary: Vec<Arc<Lane>>,
    openalex: Arc<Lane>,
    wikipedia: Arc<Lane>,
    pages: Vec<Arc<Lane>>,
}

impl Services {
    pub fn new(endpoints: Endpoints, exa_key: Option<String>, exa_results: usize) -> Self {
        let ms = Duration::from_millis;
        let exa = Exa { url: endpoints.exa, key: exa_key, results: exa_results };
        let mut primary = vec![
            Lane::new(Parallel { url: endpoints.parallel }, 4, Duration::ZERO),
            // Exa refuses bursts.
            Lane::new(exa, 2, ms(400)),
        ];
        if let Some(base) = endpoints.searxng {
            primary.push(Lane::new(Searxng { base }, 3, Duration::ZERO));
        }
        Self {
            primary,
            openalex: Lane::new(OpenAlex { url: endpoints.openalex }, 2, ms(150)),
            wikipedia: Lane::new(Wikipedia { url: endpoints.wikipedia }, 2, ms(150)),
            pages: endpoints
                .pages
                .into_iter()
                .map(|(page, url)| Lane::new(SearchPage { page, url }, 1, ms(500)))
                .collect(),
        }
    }

    fn spawn(&self, jobs: Vec<(Arc<Lane>, String)>, objective: &str) -> Round {
        let (sender, receiver) = mpsc::unbounded_channel();
        let handles = jobs
            .into_iter()
            .map(|(lane, text)| {
                let sender = sender.clone();
                let objective = objective.to_string();
                tauri::async_runtime::spawn(async move {
                    if let Some(hits) = lane.search(&shared_client(), &text, &objective).await {
                        let _ = sender.send(Batch { hits });
                    }
                })
            })
            .collect();
        Round { receiver, handles, heard: None }
    }

    /// Every query to the main services side by side; scholarly and reference
    /// queries to OpenAlex and Wikipedia as well.
    pub fn search(&self, queries: &[Query], objective: &str) -> Round {
        let mut jobs = Vec::new();
        for query in queries {
            let mut lanes = self.primary.clone();
            if query.kind == Kind::Scholarly {
                lanes.push(self.openalex.clone());
            }
            if matches!(query.kind, Kind::Scholarly | Kind::Reference) {
                lanes.push(self.wikipedia.clone());
            }
            jobs.extend(lanes.into_iter().map(|lane| (lane, query.text.clone())));
        }
        self.spawn(jobs, objective)
    }

    /// For when the main services gave nothing at all.
    pub fn search_encyclopedias(&self, query: &str) -> Round {
        let jobs = [&self.wikipedia, &self.openalex]
            .into_iter()
            .map(|lane| (lane.clone(), query.to_string()))
            .collect();
        self.spawn(jobs, query)
    }

    /// The old search pages, one after the other until one answers.
    pub async fn search_pages(&self, query: &str) -> Vec<Hit> {
        for lane in &self.pages {
            if let Some(hits) = lane.search(&shared_client(), query, query).await {
                if !hits.is_empty() {
                    return hits;
                }
            }
        }
        Vec::new()
    }

    /// Plain sentences about the services that did not answer.
    pub fn notices(&self) -> Vec<String> {
        let lanes: Vec<&Arc<Lane>> = self.primary.iter().chain([&self.openalex, &self.wikipedia]).collect();
        let working: Vec<&str> = lanes
            .iter()
            .filter(|lane| {
                let health = lane.health();
                health.answered > 0 && health.down.is_none()
            })
            .map(|lane| lane.provider.name())
            .collect();
        let instead = match working.as_slice() {
            [] => String::new(),
            [one] => format!("; used {one} only"),
            [first @ .., last] => format!("; used {} and {last}", first.join(", ")),
        };
        lanes
            .iter()
            .filter_map(|lane| {
                let health = lane.health();
                let unheard = if health.answered == 0 { health.last_fault } else { None };
                let fault = health.down.or(unheard)?;
                let mut name = lane.provider.name().to_string();
                if let Some(first) = name.get_mut(0..1) {
                    first.make_ascii_uppercase();
                }
                Some(match fault {
                    Down::Busy => format!("{name} is busy{instead}."),
                    Down::Unreachable => format!("{name} could not be reached{instead}."),
                    Down::Refused => {
                        format!("{name} refused the request{instead}. Check its key or settings.")
                    }
                })
            })
            .collect()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::knowledge::fake_provider::{json as reply, Answer, Fake};

    pub(crate) const PARALLEL: &str = include_str!("fixtures/parallel.json");
    pub(crate) const EXA: &str = include_str!("fixtures/exa.sse");

    /// A JSON-RPC reply as Parallel sends it.
    pub(crate) fn parallel_reply(rows: &[(&str, &str, &str)]) -> String {
        let results: Vec<Value> = rows
            .iter()
            .map(|(url, title, text)| json!({"url":url,"title":title,"publish_date":"2026-03-01","excerpts":[text]}))
            .collect();
        json!({"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":json!({"results":results}).to_string()}]}})
            .to_string()
    }

    /// Every service at one dead address unless a test replaces it.
    pub(crate) fn dead_endpoints() -> Endpoints {
        let dead = "http://127.0.0.1:1".to_string();
        Endpoints {
            parallel: dead.clone(),
            exa: dead.clone(),
            openalex: dead.clone(),
            wikipedia: dead.clone(),
            searxng: None,
            pages: vec![(Page::DuckDuckGo, dead)],
        }
    }

    async fn drain(mut round: Round) -> Vec<Hit> {
        let mut hits = Vec::new();
        while let Some(batch) = round.next().await {
            hits.extend(batch.hits);
        }
        hits
    }

    fn web(text: &str) -> Query {
        Query { text: text.into(), kind: Kind::Web }
    }

    #[test]
    fn both_service_shapes_are_read() {
        let parallel = Parallel { url: String::new() }.parse(PARALLEL).unwrap();
        assert_eq!(parallel.len(), 2);
        assert_eq!(parallel[0].url, "https://example.org/reef-restoration");
        assert_eq!(parallel[0].published.as_deref(), Some("2026-09-09"));
        assert_eq!(parallel[0].passages.len(), 2);
        assert_eq!(parallel[1].published, None);

        let exa = Exa { url: String::new(), key: None, results: 5 }.parse(EXA).unwrap();
        assert_eq!(exa.len(), 2);
        assert_eq!(exa[0].title, "Restoring coral reefs | Example agency");
        assert_eq!(exa[0].published.as_deref(), Some("2026-10-26"));
        assert_eq!(exa[0].passages.len(), 2);
        assert!(exa[0].passages[0].contains("Coral gardening"));
        assert_eq!(exa[1].published, None);
        assert!(!exa[0].passages.iter().any(|passage| passage.contains("Title:")));
    }

    #[test]
    fn untrusted_titles_and_links_are_cleaned() {
        assert_eq!(clean_url("javascript:alert(1)"), None);
        assert_eq!(clean_url("file:///etc/passwd"), None);
        assert_eq!(clean_url("https://user:pw@example.com/"), None);
        assert_eq!(clean_line("a\u{0007}b\r\n\u{202e}c", 10), "a b c");
        assert_eq!(clean_line(&"x".repeat(500), 300).len(), 300);
    }

    #[test]
    fn a_busy_service_rests_and_the_others_carry_on() {
        tauri::async_runtime::block_on(async {
            let refusal = vec![("retry-after".to_string(), "900".to_string())];
            let busy = Fake::new(vec![Answer::Reply(429, refusal, String::new())]);
            let good = Fake::new(vec![reply(200, parallel_reply(&[("https://a.example/1", "One", "text")]))]);
            let endpoints = Endpoints { parallel: good.url.clone(), exa: busy.url.clone(), ..dead_endpoints() };
            let services = Services::new(endpoints, None, 5);
            let hits = drain(services.search(&[web("one"), web("two"), web("three")], "q")).await;
            assert_eq!(hits.len(), 3);
            assert!(busy.calls() <= 2, "a resting service is not asked again: {}", busy.calls());
            assert_eq!(services.notices(), vec!["Exa is busy; used Parallel only.".to_string()]);
        });
    }

    #[test]
    fn a_silent_service_does_not_hold_back_the_others() {
        tauri::async_runtime::block_on(async {
            let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let exa = format!("http://{}", silent.local_addr().unwrap());
            let good = Fake::new(vec![reply(200, parallel_reply(&[("https://a.example/1", "One", "text")]))]);
            let endpoints = Endpoints { parallel: good.url.clone(), exa, ..dead_endpoints() };
            let services = Services::new(endpoints, None, 5);
            let started = Instant::now();
            let hits = drain(services.search(&[web("one")], "one")).await;
            assert_eq!(hits.len(), 1);
            assert!(started.elapsed() < Duration::from_secs(6), "{:?}", started.elapsed());
        });
    }

    #[test]
    fn a_short_limit_gets_one_pause_and_then_answers() {
        tauri::async_runtime::block_on(async {
            let stream = vec![("content-type".to_string(), "text/event-stream".to_string())];
            let exa = Fake::new(vec![
                Answer::Reply(429, vec![("retry-after".into(), "0.2".into())], String::new()),
                Answer::Reply(200, stream, EXA.into()),
            ]);
            let services = Services::new(Endpoints { exa: exa.url.clone(), ..dead_endpoints() }, None, 5);
            let hits = drain(services.search(&[web("reef")], "reef")).await;
            assert_eq!(hits.len(), 2);
            let times = exa.times();
            assert!(times[1] - times[0] >= Duration::from_millis(200));
        });
    }

    #[test]
    fn provider_text_loses_its_markup_and_keeps_its_signs() {
        for (raw, clean) in [
            ("evapotranspiration <sup>19</sup> , which", "evapotranspiration, which"),
            ("rose<sup><a href=\"#r3\">[3,4]</a></sup> sharply<sup>1\u{2013}3</sup>.", "rose sharply."),
            ("H<sub>2</sub>O, 10<sup>6</sup> cells per m<sup>2</sup>", "H2O, 10<sup>6</sup> cells per m<sup>2</sup>"),
            ("<p>One</p><p><em>two</em><br/>three</p>", "One two three"),
            ("A &amp; B&nbsp;&ndash; &#8220;C&#x201d;", "A & B \u{2013} \u{201c}C\u{201d}"),
            ("x < 5 and y > 2, a<b and c>d, Vec<T>", "x < 5 and y > 2, a<b and c>d, Vec<T>"),
            ("**bold** [link](https://a.example) `<div>` AT&T", "**bold** [link](https://a.example) `<div>` AT&T"),
            ("seen<!-- not --> here<script>no()</script>", "seen here"),
        ] {
            let found = strip_markup(raw);
            let found = found.split_whitespace().collect::<Vec<_>>().join(" ");
            let clean = clean.replace("10<sup>6</sup>", "106").replace("m<sup>2</sup>", "m2");
            assert_eq!(found, clean, "{raw}");
        }
        let found = hit("CO<sub>2</sub> uptake", "https://a.example/", None, vec!["Rates <sup>7</sup> fell &lt;b&gt;".into()]).unwrap();
        assert_eq!(found.title, "CO2 uptake");
        assert_eq!(found.passages, ["Rates fell <b>"]);
    }
}
