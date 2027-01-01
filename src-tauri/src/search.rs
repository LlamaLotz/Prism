//! Web search for chat and the agent, with optional `mrkrsl/web-search-mcp`
//! first. Uses the research services (`knowledge::research::providers`) and
//! holds the parsers of the old search pages they fall back to. Every run asks
//! for authorization once for the whole destination set.
use crate::knowledge::research::{providers, rank};
use crate::{knowledge, WebSearchResult};
use scraper::{Html, Selector};
use std::collections::HashSet;
use std::time::Duration;

const MAX_RESULTS: usize = 10;
const MAX_SNIPPET_CHARS: usize = 1_200;
const NOTHING_FOUND: &str = "No search service returned results. Check your internet connection, or add an Exa key or your own SearXNG server address in Settings.";

/// One authorization decision covers the whole search run (MCP and search
/// services alike), so the user never gets a popup per endpoint. When a
/// session/turn scope is supplied, one approval is reused for that scope.
async fn authorize(
    app: &tauri::AppHandle,
    query: &str,
    grant_scope: Option<&str>,
) -> Result<(), String> {
    let searxng = crate::config::load_runtime_config(app)
        .map(|config| config.research_searxng_url)
        .unwrap_or_default();
    knowledge::models::authorize_async_scoped(
        app,
        &format!("Web search: {}", providers::destinations(&searxng)),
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
    // the search services so web search always succeeds when enabled.
    if mcp_enabled(&app) {
        if let Ok(results) = crate::mcp_search::search_web(&app, &query).await {
            let results = bound(results);
            if !results.is_empty() {
                return Ok(results);
            }
        }
    }
    search_services(&knowledge::research::services(&app, MAX_RESULTS), &query).await
}

/// The services research uses, with the same fallbacks.
async fn search_services(
    services: &providers::Services,
    query: &str,
) -> Result<Vec<WebSearchResult>, String> {
    let literal = [providers::Query {
        text: query.chars().take(400).collect(),
        kind: providers::Kind::Web,
    }];
    let mut pool = rank::Pool::default();
    let mut round = services.search(&literal, query);
    while let Some(batch) = watched(round.next()).await? {
        pool.add(batch.hits, 1.0);
    }
    if pool.entries.is_empty() {
        let mut round = services.search_encyclopedias(query);
        while let Some(batch) = watched(round.next()).await? {
            pool.add(batch.hits, 1.0);
        }
    }
    if pool.entries.is_empty() {
        pool.add(watched(services.search_pages(query)).await?, 1.0);
    }
    let today = crate::knowledge::research::notes::retrieved_date(crate::study::now());
    let year = today.get(..4).and_then(|year| year.parse().ok()).unwrap_or(2026);
    let question = rank::Question {
        text: query,
        context: &[],
        year,
        meaning: None,
    };
    let order = rank::rank(&mut pool.entries, &question);
    let terms = rank::term_list(query);
    let results = bound(
        order
            .into_iter()
            .map(|at| &pool.entries[at])
            .filter(|entry| entry.duplicate_of.is_none())
            .take(MAX_RESULTS)
            .map(|entry| WebSearchResult {
                title: entry.title.clone(),
                url: entry.url.clone(),
                snippet: entry.passages(&terms).join(" ... ").chars().take(MAX_SNIPPET_CHARS).collect(),
            })
            .collect(),
    );
    if results.is_empty() {
        return Err(NOTHING_FOUND.into());
    }
    Ok(results)
}

/// Looks for a cancel of the job this search belongs to while it waits.
async fn watched<T>(future: impl std::future::Future<Output = T>) -> Result<T, String> {
    let mut future = std::pin::pin!(future);
    loop {
        tokio::select! {
            value = &mut future => return Ok(value),
            _ = tokio::time::sleep(Duration::from_millis(100)) => knowledge::jobs::checkpoint()?,
        }
    }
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

// ---------------------------------------------------------------------------
// DuckDuckGo Lite + HTML
// ---------------------------------------------------------------------------

pub(crate) fn parse_duckduckgo_lite(body: &str) -> Vec<WebSearchResult> {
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
// Brave Search HTML
// ---------------------------------------------------------------------------

pub(crate) fn parse_brave(body: &str) -> Vec<WebSearchResult> {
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
    use crate::knowledge::fake_provider::{json, Fake};
    use providers::tests::{dead_endpoints, parallel_reply};

    #[test]
    fn snippets_are_stripped_and_entity_decoded() {
        assert_eq!(
            plain("<span class=\"searchmatch\">Rust</span> &amp; tokio"),
            "Rust & tokio"
        );
        assert_eq!(plain("  "), "");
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
    fn brave_rows_are_parsed() {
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
    fn chat_search_returns_passages_as_snippets() {
        let parallel = Fake::new(vec![json(
            200,
            parallel_reply(&[("https://a.example/1", "Coral", &"coral reef restoration works. ".repeat(100))]),
        )]);
        let endpoints = providers::Endpoints { parallel: parallel.url.clone(), ..dead_endpoints() };
        let services = providers::Services::new(endpoints, None, 10);
        let rows = tauri::async_runtime::block_on(search_services(&services, "coral reef")).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].snippet.starts_with("coral reef restoration"));
        assert!(rows[0].snippet.chars().count() > 280 && rows[0].snippet.chars().count() <= 1_200);
    }

    #[test]
    fn chat_search_says_what_to_do_when_nothing_answers() {
        let services = providers::Services::new(dead_endpoints(), None, 10);
        let error = tauri::async_runtime::block_on(search_services(&services, "coral")).err().unwrap();
        assert!(error.contains("internet connection") && error.contains("SearXNG"), "{error}");
    }
}
