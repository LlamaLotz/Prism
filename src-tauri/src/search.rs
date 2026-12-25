//! Keyless web search with optional `mrkrsl/web-search-mcp` first.
//!
//! General-web providers: DuckDuckGo Lite, DuckDuckGo HTML, Brave Search HTML
//! and SearXNG JSON/HTML, using modern browser headers. When those yield
//! nothing (bot walls, network restrictions), public keyless knowledge APIs
//! (Wikipedia, Hacker News, Stack Exchange) keep search usable. Every run asks
//! for authorization once for the whole destination set.
use crate::{knowledge, WebSearchResult};
use scraper::{Html, Selector};
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;

const MAX_RESULTS: usize = 10;
const BROWSER_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const SEARCH_DESTINATIONS: &str =
    "Public web search providers (DuckDuckGo, Brave Search, SearXNG, Wikipedia, Hacker News, Stack Exchange)";

fn client() -> Result<reqwest::Client, String> {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::ACCEPT,
        reqwest::header::HeaderValue::from_static(
            "text/html,application/xhtml+xml,application/xml;q=0.9,application/json;q=0.8,*/*;q=0.7",
        ),
    );
    headers.insert(
        reqwest::header::ACCEPT_LANGUAGE,
        reqwest::header::HeaderValue::from_static("en-US,en;q=0.9"),
    );
    headers.insert(
        reqwest::header::CACHE_CONTROL,
        reqwest::header::HeaderValue::from_static("no-cache"),
    );
    reqwest::Client::builder()
        .user_agent(BROWSER_USER_AGENT)
        .default_headers(headers)
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()
        .map_err(|e| e.to_string())
}

/// One authorization decision covers the whole search run (MCP and built-in
/// providers alike), so the user never gets a popup per endpoint. When a
/// session/turn scope is supplied, one approval is reused for that scope.
async fn authorize(
    app: &tauri::AppHandle,
    query: &str,
    grant_scope: Option<&str>,
) -> Result<(), String> {
    knowledge::models::authorize_async_scoped(
        app,
        SEARCH_DESTINATIONS,
        "WEB_SEARCH",
        query,
        false,
        false,
        grant_scope,
    )
    .await
}

fn mcp_enabled(app: &tauri::AppHandle) -> bool {
    crate::config::load_runtime_config(app)
        .map(|config| config.web_search_mcp_enabled)
        .unwrap_or(false)
}

/// Searches the web for `query`. Consent is checked once before any external
/// request; a Strict Local policy still refuses the whole operation.
pub(crate) async fn run(
    app: tauri::AppHandle,
    query: String,
) -> Result<Vec<WebSearchResult>, String> {
    run_with_grant(app, query, None).await
}

pub(crate) async fn run_with_grant(
    app: tauri::AppHandle,
    query: String,
    grant_scope: Option<String>,
) -> Result<Vec<WebSearchResult>, String> {
    let query = query.trim().to_string();
    if query.is_empty() {
        return Err("Enter a search query.".into());
    }

    authorize(&app, &query, grant_scope.as_deref()).await?;
    // Prefer the user-enabled local MCP client; any failure falls through to
    // the built-in Rust providers so web search always succeeds when enabled.
    if mcp_enabled(&app) {
        if let Ok(results) = crate::mcp_search::search_web(&app, &query).await {
            let results = bound(results);
            if !results.is_empty() {
                return Ok(results);
            }
        }
    }
    if let Some(results) = general_search(&query).await {
        let results = bound(results);
        if !results.is_empty() {
            return Ok(results);
        }
    }

    // Wikipedia and Hacker News serve readable HTML; Stack Exchange pages sit
    // behind a bot wall, so it comes last and simply drops out when unreadable.
    let (wikipedia_rows, hacker_rows, stack_rows) = tokio::join!(
        wikipedia(&query),
        hacker_news(&query),
        stackexchange(&query)
    );
    let mut results = wikipedia_rows;
    results.extend(hacker_rows);
    results.extend(stack_rows);
    let results = bound(results);
    if !results.is_empty() {
        return Ok(results);
    }
    Err(
        "No search provider returned results. This network blocks the web search endpoints and the fallback sources had no matches.".into(),
    )
}

async fn general_search(query: &str) -> Option<Vec<WebSearchResult>> {
    if let Ok(results) = duckduckgo_lite(query).await {
        if !results.is_empty() {
            return Some(results);
        }
    }
    if let Ok(results) = duckduckgo(query).await {
        if !results.is_empty() {
            return Some(results);
        }
    }
    if let Ok(results) = brave_search(query).await {
        if !results.is_empty() {
            return Some(results);
        }
    }
    if let Ok(results) = searxng(query).await {
        if !results.is_empty() {
            return Some(results);
        }
    }
    None
}

/// De-duplicates by canonical URL, drops unusable rows and caps the list.
/// Result order is preserved so the primary provider keeps its ranking.
fn bound(results: Vec<WebSearchResult>) -> Vec<WebSearchResult> {
    let mut seen = HashSet::new();
    results
        .into_iter()
        .filter(|result| {
            let url = result.url.trim();
            !result.title.trim().is_empty()
                && (url.starts_with("https://") || url.starts_with("http://"))
                && seen.insert(url_dedupe_key(url))
        })
        .take(MAX_RESULTS)
        .collect()
}

fn url_dedupe_key(url: &str) -> String {
    let trimmed = url.trim();
    if let Ok(parsed) = reqwest::Url::parse(trimmed) {
        let host = parsed.host_str().unwrap_or("").to_lowercase();
        let path = parsed.path().trim_end_matches('/');
        let query = parsed.query().unwrap_or("");
        format!(
            "{}://{}{}{}",
            parsed.scheme().to_lowercase(),
            host,
            path,
            if query.is_empty() {
                String::new()
            } else {
                format!("?{query}")
            }
        )
    } else {
        trimmed.trim_end_matches('/').to_string()
    }
}

/// Extracts readable text from a search-provider snippet. Provider snippets are
/// HTML fragments with match markup and entities.
fn plain(html: &str) -> String {
    if html.trim().is_empty() {
        return String::new();
    }
    Html::parse_fragment(html)
        .root_element()
        .text()
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn clean_result_url(href: &str) -> Option<String> {
    let href = href.trim();
    if href.is_empty() {
        return None;
    }
    if href.starts_with("http://") || href.starts_with("https://") {
        // Keep direct destination URLs exactly as providers emit them (no
        // trailing-slash rewriting); only reject malformed/non-http targets.
        let parsed = reqwest::Url::parse(href).ok()?;
        let host = parsed.host_str()?.to_lowercase();
        if host.ends_with("duckduckgo.com") && parsed.path().starts_with("/l/") {
            for (key, value) in parsed.query_pairs() {
                if key == "uddg" {
                    let decoded = value.into_owned();
                    if decoded.starts_with("http://") || decoded.starts_with("https://") {
                        return Some(decoded);
                    }
                }
            }
            return None;
        }
        if host.ends_with("duckduckgo.com") {
            return None;
        }
        return Some(href.to_string());
    }
    let absolute = if let Some(rest) = href.strip_prefix("//") {
        format!("https://{rest}")
    } else if href.starts_with('/') {
        format!("https://duckduckgo.com{href}")
    } else {
        return None;
    };
    let parsed = reqwest::Url::parse(&absolute).ok()?;
    let host = parsed.host_str()?.to_lowercase();
    if host.ends_with("duckduckgo.com") && parsed.path().starts_with("/l/") {
        for (key, value) in parsed.query_pairs() {
            if key == "uddg" {
                let decoded = value.into_owned();
                if decoded.starts_with("http://") || decoded.starts_with("https://") {
                    return Some(decoded);
                }
            }
        }
        return None;
    }
    if host.ends_with("duckduckgo.com") {
        return None;
    }
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return None;
    }
    Some(absolute)
}

async fn fetch_html(url: &str) -> Result<String, String> {
    let response = client()?
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("Search source returned HTTP {}", response.status().as_u16()));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("Failed to read response: {e}"))?;
    let limit = bytes.len().min(2 * 1024 * 1024);
    Ok(String::from_utf8_lossy(&bytes[..limit]).into_owned())
}

// ---------------------------------------------------------------------------
// DuckDuckGo Lite + HTML
// ---------------------------------------------------------------------------

async fn duckduckgo_lite(query: &str) -> Result<Vec<WebSearchResult>, String> {
    let url = format!(
        "https://lite.duckduckgo.com/lite/?q={}",
        urlencoding::encode(query)
    );
    let body = fetch_html(&url).await?;
    Ok(parse_duckduckgo_lite(&body))
}

fn parse_duckduckgo_lite(body: &str) -> Vec<WebSearchResult> {
    let document = Html::parse_document(body);
    let Ok(link) = Selector::parse("a.result-link, a[rel=\"nofollow\"]") else {
        return Vec::new();
    };
    let Ok(snippet_selector) = Selector::parse("td.result-snippet, .result-snippet") else {
        return Vec::new();
    };
    let snippets: Vec<String> = document
        .select(&snippet_selector)
        .map(|element| plain(&element.text().collect::<String>()))
        .collect();
    let mut results = Vec::new();
    for (index, element) in document.select(&link).enumerate() {
        let title = plain(&element.text().collect::<String>());
        let Some(href) = element.value().attr("href") else {
            continue;
        };
        let Some(url) = clean_result_url(href) else {
            continue;
        };
        if title.is_empty() {
            continue;
        }
        results.push(WebSearchResult {
            title,
            url,
            snippet: snippets.get(index).cloned().unwrap_or_default(),
        });
        if results.len() >= 8 {
            break;
        }
    }
    results
}

async fn duckduckgo(query: &str) -> Result<Vec<WebSearchResult>, String> {
    let url = format!(
        "https://html.duckduckgo.com/html/?q={}",
        urlencoding::encode(query)
    );
    let body = fetch_html(&url).await?;
    Ok(parse_duckduckgo(&body))
}

pub(crate) fn parse_duckduckgo(body: &str) -> Vec<WebSearchResult> {
    let document = Html::parse_document(body);
    let Ok(link) = Selector::parse(".result__a") else {
        return Vec::new();
    };
    let Ok(snippet) = Selector::parse(".result__snippet") else {
        return Vec::new();
    };
    let Ok(container) = Selector::parse(".result.results_links") else {
        return Vec::new();
    };
    let mut results = Vec::new();
    for item in document.select(&container) {
        let title = item
            .select(&link)
            .next()
            .map(|element| element.text().collect::<String>().trim().to_string())
            .unwrap_or_default();
        let url = item
            .select(&link)
            .next()
            .and_then(|element| element.value().attr("href"))
            .and_then(clean_result_url)
            .unwrap_or_default();
        let snippet = item
            .select(&snippet)
            .next()
            .map(|element| element.text().collect::<String>().trim().to_string())
            .unwrap_or_default();
        if !title.is_empty() && !url.is_empty() {
            results.push(WebSearchResult {
                title,
                url,
                snippet,
            });
        }
        if results.len() >= 5 {
            break;
        }
    }
    results
}

// ---------------------------------------------------------------------------
// Brave Search HTML + SearXNG JSON
// ---------------------------------------------------------------------------

async fn brave_search(query: &str) -> Result<Vec<WebSearchResult>, String> {
    let url = format!(
        "https://search.brave.com/search?q={}",
        urlencoding::encode(query)
    );
    let body = fetch_html(&url).await?;
    Ok(parse_brave(&body))
}

fn parse_brave(body: &str) -> Vec<WebSearchResult> {
    let document = Html::parse_document(body);
    let primary = Selector::parse(
        "a[data-testid=\"result-title-a\"], .snippet-title, .snippet-title-row a, a.heading-serpresult",
    );
    let title_selector = primary.ok();
    let mut results = Vec::new();
    if let Some(selector) = title_selector.as_ref() {
        for anchor in document.select(selector) {
            let href = anchor.value().attr("href").unwrap_or("").trim();
            if !(href.starts_with("http://") || href.starts_with("https://")) {
                continue;
            }
            let title = plain(&anchor.text().collect::<String>());
            if title.is_empty() {
                continue;
            }
            let mut snippet = String::new();
            if anchor.parent().is_some() {
                let mut current = anchor.parent().and_then(scraper::ElementRef::wrap);
                for _ in 0..4 {
                    let Some(container) = current else { break };
                    if let Ok(snippet_selector) =
                        Selector::parse(".snippet-description, .snippet-content, .description")
                    {
                        if let Some(found) = container.select(&snippet_selector).next() {
                            snippet = plain(&found.text().collect::<String>());
                            if !snippet.is_empty() {
                                break;
                            }
                        }
                    }
                    current = container.parent().and_then(scraper::ElementRef::wrap);
                }
            }
            results.push(WebSearchResult {
                title,
                url: href.to_string(),
                snippet,
            });
            if results.len() >= 10 {
                break;
            }
        }
    }
    if results.is_empty() {
        if let Ok(selector) = Selector::parse("a[href]") {
            for anchor in document.select(&selector) {
                let href = anchor.value().attr("href").unwrap_or("").trim();
                if !(href.starts_with("http://") || href.starts_with("https://")) {
                    continue;
                }
                let lower = href.to_lowercase();
                if lower.contains("brave.com")
                    || lower.contains("/settings")
                    || lower.contains("/search?")
                {
                    continue;
                }
                let title = plain(&anchor.text().collect::<String>());
                if title.chars().count() < 8 {
                    continue;
                }
                results.push(WebSearchResult {
                    title,
                    url: href.to_string(),
                    snippet: String::new(),
                });
                if results.len() >= 8 {
                    break;
                }
            }
        }
    }
    results
}

async fn searxng(query: &str) -> Result<Vec<WebSearchResult>, String> {
    let encoded = urlencoding::encode(query);
    let json_url = format!("https://searx.be/search?q={encoded}&format=json");
    if let Ok(value) = fetch_json(&json_url).await {
        let results = parse_searxng_json(&value);
        if !results.is_empty() {
            return Ok(results);
        }
    }
    let html_url = format!("https://searx.be/search?q={encoded}");
    let body = fetch_html(&html_url).await?;
    Ok(parse_searxng_html(&body))
}

fn parse_searxng_json(value: &Value) -> Vec<WebSearchResult> {
    value
        .get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let title = plain(item.get("title")?.as_str()?);
            let url = item
                .get("url")
                .and_then(Value::as_str)?
                .trim()
                .to_string();
            if title.is_empty() || !(url.starts_with("http://") || url.starts_with("https://")) {
                return None;
            }
            let snippet = item
                .get("content")
                .or_else(|| item.get("snippet"))
                .and_then(Value::as_str)
                .map(plain)
                .unwrap_or_default();
            Some(WebSearchResult {
                title,
                url,
                snippet,
            })
        })
        .take(10)
        .collect()
}

fn parse_searxng_html(body: &str) -> Vec<WebSearchResult> {
    let document = Html::parse_document(body);
    let Ok(container) = Selector::parse("article.result") else {
        return Vec::new();
    };
    let Ok(link) = Selector::parse("h3 a, a.url_wrapper, a") else {
        return Vec::new();
    };
    let Ok(snippet_selector) = Selector::parse(".content, p.content") else {
        return Vec::new();
    };
    let mut results = Vec::new();
    for item in document.select(&container) {
        let Some(anchor) = item.select(&link).next() else {
            continue;
        };
        let href = anchor.value().attr("href").unwrap_or("").trim();
        if !(href.starts_with("http://") || href.starts_with("https://")) {
            continue;
        }
        let title = plain(&anchor.text().collect::<String>());
        if title.is_empty() {
            continue;
        }
        let snippet = item
            .select(&snippet_selector)
            .next()
            .map(|element| plain(&element.text().collect::<String>()))
            .unwrap_or_default();
        results.push(WebSearchResult {
            title,
            url: href.to_string(),
            snippet,
        });
        if results.len() >= 10 {
            break;
        }
    }
    results
}

// ---------------------------------------------------------------------------
// Keyless knowledge fallbacks
// ---------------------------------------------------------------------------

fn parse_wikipedia(value: &Value) -> Vec<WebSearchResult> {
    value
        .get("query")
        .and_then(|query| query.get("search"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let title = plain(item.get("title")?.as_str()?);
            if title.is_empty() {
                return None;
            }
            let url = format!(
                "https://en.wikipedia.org/wiki/{}",
                urlencoding::encode(&title.replace(' ', "_"))
            );
            Some(WebSearchResult {
                title,
                url,
                snippet: plain(item.get("snippet").and_then(Value::as_str).unwrap_or("")),
            })
        })
        .collect()
}

async fn wikipedia(query: &str) -> Vec<WebSearchResult> {
    let url = format!(
        "https://en.wikipedia.org/w/api.php?action=query&list=search&srsearch={}&format=json&srlimit=5&utf8=1",
        urlencoding::encode(query)
    );
    fetch_json(&url)
        .await
        .map(|value| parse_wikipedia(&value))
        .unwrap_or_default()
}

fn parse_stackexchange(value: &Value) -> Vec<WebSearchResult> {
    value
        .get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let title = plain(item.get("title")?.as_str()?);
            let url = item.get("link")?.as_str()?.to_string();
            if title.is_empty() {
                return None;
            }
            let tags = item
                .get("tags")
                .and_then(Value::as_array)
                .map(|tags| {
                    tags.iter()
                        .filter_map(Value::as_str)
                        .take(3)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            Some(WebSearchResult {
                title,
                url,
                snippet: if tags.is_empty() {
                    "Stack Overflow".into()
                } else {
                    format!("Stack Overflow · {tags}")
                },
            })
        })
        .collect()
}

async fn stackexchange(query: &str) -> Vec<WebSearchResult> {
    let url = format!(
        "https://api.stackexchange.com/2.3/search/advanced?order=desc&sort=relevance&q={}&site=stackoverflow&pagesize=5",
        urlencoding::encode(query)
    );
    fetch_json(&url)
        .await
        .map(|value| parse_stackexchange(&value))
        .unwrap_or_default()
}

fn parse_hacker_news(value: &Value) -> Vec<WebSearchResult> {
    value
        .get("hits")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|hit| {
            let title = hit.get("title").and_then(Value::as_str)?.trim().to_string();
            if title.is_empty() {
                return None;
            }
            let url = hit
                .get("url")
                .and_then(Value::as_str)
                .filter(|url| !url.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    let id = hit.get("objectID").and_then(Value::as_str).unwrap_or_default();
                    format!("https://news.ycombinator.com/item?id={id}")
                });
            let snippet = hit
                .get("story_text")
                .and_then(Value::as_str)
                .map(plain)
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| "Hacker News discussion".into());
            Some(WebSearchResult {
                title,
                url,
                snippet,
            })
        })
        .collect()
}

async fn hacker_news(query: &str) -> Vec<WebSearchResult> {
    let url = format!(
        "https://hn.algolia.com/api/v1/search?query={}&tags=story&hitsPerPage=5",
        urlencoding::encode(query)
    );
    fetch_json(&url)
        .await
        .map(|value| parse_hacker_news(&value))
        .unwrap_or_default()
}

async fn fetch_json(url: &str) -> Result<Value, String> {
    let response = client()?.get(url).send().await.map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("Search source returned HTTP {}", response.status().as_u16()));
    }
    response.json().await.map_err(|e| e.to_string())
}

/// Fetches a readable web page for the agent `web_fetch_page` tool. Uses the
/// local MCP browser extraction when enabled, then falls back to the bounded
/// Rust HTML fetcher.
pub(crate) async fn fetch_page(
    app: &tauri::AppHandle,
    url: &str,
) -> Result<serde_json::Value, String> {
    fetch_page_with_grant(app, url, None).await
}

pub(crate) async fn fetch_page_with_grant(
    app: &tauri::AppHandle,
    url: &str,
    grant_scope: Option<&str>,
) -> Result<serde_json::Value, String> {
    let url = url.trim();
    let parsed = reqwest::Url::parse(url).map_err(|_| "Enter a valid http(s) URL".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("Enter a valid http(s) URL".into());
    }
    knowledge::models::authorize_async_scoped(
        app,
        "Public web page fetch",
        "WEB_FETCH",
        url,
        false,
        false,
        grant_scope,
    )
    .await?;
    if mcp_enabled(app) {
        if let Ok(text) = crate::mcp_search::fetch_page_content(app, url).await {
            if !text.trim().is_empty() {
                let title = text
                    .lines()
                    .find_map(|line| {
                        line.trim()
                            .strip_prefix("**Title:**")
                            .map(str::trim)
                            .filter(|title| !title.is_empty())
                            .map(str::to_string)
                    })
                    .unwrap_or_else(|| parsed.host_str().unwrap_or("Web page").to_string());
                return Ok(serde_json::json!({
                    "url": url,
                    "title": title,
                    "text": text.chars().take(60_000).collect::<String>(),
                }));
            }
        }
    }
    let page =
        knowledge::research::fetch::fetch_page_preauthorized(app, url, url).await?;
    Ok(serde_json::json!({
        "url": page.url,
        "title": page.title,
        "text": page.text,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn snippets_are_stripped_and_entity_decoded() {
        assert_eq!(
            plain("<span class=\"searchmatch\">Rust</span> &amp; tokio"),
            "Rust & tokio"
        );
        assert_eq!(plain("  "), "");
    }

    #[test]
    fn wikipedia_rows_become_article_urls() {
        let value = json!({"query":{"search":[
            {"title":"Rust (programming language)","snippet":"<span class=\"searchmatch\">Rust</span> is a language."},
            {"title":"","snippet":"skip"}
        ]}});
        let rows = parse_wikipedia(&value);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Rust (programming language)");
        assert_eq!(rows[0].snippet, "Rust is a language.");
        assert!(rows[0].url.starts_with("https://en.wikipedia.org/wiki/Rust_"));
    }

    #[test]
    fn stackexchange_rows_keep_titles_and_links() {
        let value = json!({"items":[
            {"title":"How do Rust async runtimes handle channels?","link":"https://stackoverflow.com/q/1","tags":["rust","async"]}
        ]});
        let rows = parse_stackexchange(&value);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].url, "https://stackoverflow.com/q/1");
        assert!(rows[0].snippet.contains("rust, async"));
    }

    #[test]
    fn hacker_news_falls_back_to_the_discussion_url() {
        let value = json!({"hits":[
            {"title":"Ask HN: best async runtime?","url":null,"objectID":"42","story_text":"<p>Discuss</p>"},
            {"title":"Tokio internals","url":"https://example.com/tokio","objectID":"43"}
        ]});
        let rows = parse_hacker_news(&value);
        assert_eq!(rows[0].url, "https://news.ycombinator.com/item?id=42");
        assert_eq!(rows[0].snippet, "Discuss");
        assert_eq!(rows[1].url, "https://example.com/tokio");
    }

    #[test]
    fn duckduckgo_challenge_pages_yield_no_rows() {
        assert!(parse_duckduckgo("<html><body>challenge</body></html>").is_empty());
        let body = r#"<div class="result results_links"><a class="result__a" href="https://example.com">Example</a><a class="result__snippet">An example result.</a></div>"#;
        let rows = parse_duckduckgo(body);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].url, "https://example.com");
    }

    #[test]
    fn duckduckgo_redirect_urls_are_decoded() {
        let body = r#"<div class="result results_links"><a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.org%2Fpage%3Fa%3D1">Example</a><a class="result__snippet">Snippet</a></div>"#;
        let rows = parse_duckduckgo(body);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].url, "https://example.org/page?a=1");
    }

    #[test]
    fn duckduckgo_lite_rows_are_parsed() {
        let body = r#"<html><body><table>
            <tr><td><a rel="nofollow" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Ftokio.rs%2Ftutorial" class="result-link">Tokio Tutorial</a></td></tr>
            <tr><td class="result-snippet">Async runtime guide.</td></tr>
            <tr><td><a rel="nofollow" href="https://example.com/blocked" class="result-link">Example</a></td></tr>
            <tr><td class="result-snippet">Second.</td></tr>
        </table></body></html>"#;
        let rows = parse_duckduckgo_lite(body);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].url, "https://tokio.rs/tutorial");
        assert_eq!(rows[0].title, "Tokio Tutorial");
        assert_eq!(rows[0].snippet, "Async runtime guide.");
        assert_eq!(rows[1].url, "https://example.com/blocked");
        assert_eq!(rows[1].snippet, "Second.");
    }

    #[test]
    fn brave_and_searxng_rows_are_parsed() {
        let brave = r#"<html><body><div id="results">
            <div class="snippet"><a data-testid="result-title-a" href="https://docs.rs/tokio">Tokio documentation</a>
            <div class="snippet-description">Async runtime for Rust.</div></div>
            <a href="https://search.brave.com/search?q=settings">Brave settings</a>
        </div></body></html>"#;
        let rows = parse_brave(brave);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Tokio documentation");
        assert_eq!(rows[0].url, "https://docs.rs/tokio");
        assert_eq!(rows[0].snippet, "Async runtime for Rust.");

        let json_value = json!({"results": [
            {"title": "Rust Async Book", "url": "https://rust-lang.github.io/async-book/", "content": "Guide"}
        ]});
        let rows = parse_searxng_json(&json_value);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].snippet, "Guide");

        let html = r#"<html><body><article class="result">
            <h3><a href="https://example.org/rust">Rust article</a></h3>
            <p class="content">Readable summary.</p>
        </article></body></html>"#;
        let rows = parse_searxng_html(html);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].url, "https://example.org/rust");
        assert_eq!(rows[0].snippet, "Readable summary.");
    }

    #[test]
    #[ignore = "requires network access"]
    fn live_fallbacks_return_readable_results() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let rows = runtime.block_on(async {
            let mut rows = wikipedia("rust async runtime").await;
            rows.extend(hacker_news("rust async runtime").await);
            rows
        });
        assert!(!rows.is_empty());
        assert!(rows.iter().any(|row| row.url.starts_with("https://")));
    }

    #[test]
    fn results_are_deduped_and_capped() {
        let rows = (0..15)
            .map(|index| WebSearchResult {
                title: format!("result {index}"),
                url: format!("https://example.com/{}", index % 12),
                snippet: String::new(),
            })
            .collect();
        let rows = bound(rows);
        assert_eq!(rows.len(), MAX_RESULTS);
        let mut urls = rows.iter().map(|row| row.url.clone()).collect::<Vec<_>>();
        urls.sort();
        urls.dedup();
        assert_eq!(urls.len(), rows.len());
    }

    #[test]
    fn dedupe_ignores_trailing_slash_and_case() {
        let rows = vec![
            WebSearchResult {
                title: "One".into(),
                url: "https://EXAMPLE.com/a/".into(),
                snippet: String::new(),
            },
            WebSearchResult {
                title: "Duplicate".into(),
                url: "https://example.com/a".into(),
                snippet: String::new(),
            },
            WebSearchResult {
                title: "Two".into(),
                url: "https://example.com/b".into(),
                snippet: String::new(),
            },
        ];
        let rows = bound(rows);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].title, "One");
    }

    #[test]
    fn fallback_queries_are_documented_by_error_text() {
        assert!(SEARCH_DESTINATIONS.contains("Wikipedia"));
        assert!(SEARCH_DESTINATIONS.contains("DuckDuckGo"));
    }
}
