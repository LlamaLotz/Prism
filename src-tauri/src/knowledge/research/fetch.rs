//! Safe HTML fetching and readable-text extraction for research.
use reqwest::{
    header::{ACCEPT, ACCEPT_LANGUAGE, CONTENT_TYPE},
    redirect::Policy,
    Url,
};
use scraper::{ElementRef, Html, Selector};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, ToSocketAddrs},
    time::Duration,
};

use super::dedupe::sha256_hex;

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_CHARS: usize = 240_000;
const MAX_REDIRECTS: usize = 5;
const BROWSER_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const SKIP: [&str; 10] = [
    "nav", "footer", "header", "aside", "form", "script", "style", "noscript", "iframe", "template",
];
/// A page that answers but keeps its content back.
pub(crate) const BLOCKED: &str = "The site did not let Prism read this page.";
const PRIVATE_ADDRESS: &str = "Prism can't open private network addresses.";
// Walls are short; longer text is never judged by its words.
const LONGEST_WALL: usize = 20_000;
const WALL_SIGNS: [&str; 31] = [
    "enable javascript", "javascript is disabled", "javascript is required", "requires javascript",
    "turn on javascript", "a required part of this site couldn", "checking your browser",
    "checking if the site connection is secure", "verify you are human", "verifying you are human",
    "verify that you are human", "verify you're human", "are you a robot", "not a robot",
    "complete the security check", "security of your connection", "unusual traffic from your",
    "access denied", "access to this page has been denied", "you don't have permission to access",
    "you have been blocked", "request blocked", "request unsuccessful", "403 forbidden",
    "pardon our interruption", "enable cookies", "complete the captcha", "solve the captcha",
    "disable any ad blocker", "performance & security by cloudflare", "_cf_chl_opt",
];
const CONSENT_SIGNS: [&str; 6] = [
    "before you continue", "we value your privacy", "we use cookies", "uses cookies",
    "accept all cookies", "consent to the use",
];
const CONSENT_WORDS: [&str; 10] = [
    "cookie", "consent", "privacy", "partners", "personali", "advertis", "accept", "reject",
    "preferences", "settings",
];
const WALL_TITLES: [&str; 9] = [
    "just a moment", "attention required", "access denied", "are you a robot", "robot check",
    "security check", "403 forbidden", "before you continue", "pardon our interruption",
];

pub(crate) struct FetchedPage {
    pub url: String,
    pub title: String,
    pub text: String,
    pub hash: String,
    pub content_type: String,
    pub fetched_at: i64,
}

fn global_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    if ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
    {
        return false;
    }
    // Reserved, carrier-grade NAT, documentation, benchmarking and future use.
    if a == 0 || a >= 240 {
        return false;
    }
    if a == 100 && (64..=127).contains(&b) {
        return false;
    }
    if a == 169 && b == 254 {
        return false;
    }
    if a == 192 && b == 0 && (c == 0 || c == 2) {
        return false;
    }
    if a == 192 && b == 88 && c == 99 {
        return false;
    }
    if a == 198 && (b == 18 || b == 19) {
        return false;
    }
    if a == 198 && b == 51 && c == 100 {
        return false;
    }
    if a == 203 && b == 0 && c == 113 {
        return false;
    }
    true
}

fn global_v6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return global_v4(mapped);
    }
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() {
        return false;
    }
    let segments = ip.segments();
    // Unique local (fc00::/7), link local (fe80::/10), and anything outside
    // the global-unicast 2000::/3 block.
    if segments[0] & 0xfe00 == 0xfc00 || segments[0] & 0xffc0 == 0xfe80 {
        return false;
    }
    if segments[0] & 0xe000 != 0x2000 {
        return false;
    }
    // Documentation range (2001:db8::/32).
    if segments[0] == 0x2001 && segments[1] == 0x0db8 {
        return false;
    }
    true
}

/// Whether an address is publicly routable. Loopback, private, link-local,
/// multicast, documentation and reserved ranges are rejected so discovered
/// URLs cannot probe the local network.
pub(crate) fn is_global_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => global_v4(ip),
        IpAddr::V6(ip) => global_v6(ip),
    }
}

fn validate_url(url: &Url) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Only http and https URLs can be read".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("URLs with embedded credentials are not allowed".into());
    }
    let host = url.host_str().ok_or("URL has no host")?;
    if let Ok(ip) = host.parse::<IpAddr>() {
        if !is_global_ip(ip) {
            return Err(format!("Blocked non-public address {ip}"));
        }
        return Ok(());
    }
    let port = url.port_or_known_default().unwrap_or(80);
    let addresses: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("Could not resolve {host}: {e}"))?
        .collect();
    if addresses.is_empty() {
        return Err(format!("Could not resolve {host}"));
    }
    if let Some(address) = addresses.iter().find(|address| !is_global_ip(address.ip())) {
        return Err(format!(
            "Blocked non-public address {} for {host}",
            address.ip()
        ));
    }
    Ok(())
}

fn host_related(a: &str, b: &str) -> bool {
    let a = a.trim_end_matches('.').to_lowercase();
    let b = b.trim_end_matches('.').to_lowercase();
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a == b || a.ends_with(&format!(".{b}")) || b.ends_with(&format!(".{a}"))
}

fn registrable_site(host: &str) -> Option<String> {
    let host = host.trim_end_matches('.').to_lowercase();
    let labels: Vec<&str> = host
        .split('.')
        .filter(|label| !label.is_empty())
        .collect();
    if labels.len() < 2 {
        return None;
    }
    let two_part = matches!(
        labels[labels.len() - 1],
        "uk" | "au" | "nz" | "jp" | "br" | "in" | "za" | "ca"
    ) && matches!(labels[labels.len() - 2], "co" | "com" | "org" | "net" | "ac" | "gov");
    let take = if two_part && labels.len() >= 3 { 3 } else { 2 };
    Some(labels[labels.len() - take..].join("."))
}

fn private_hostname(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']).to_lowercase();
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") || host.ends_with(".internal") {
        return true;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return !is_global_ip(ip);
    }
    false
}

/// Allows only HTTP(S) redirects between the same site or its subdomains,
/// including `example.com -> www.example.com`, `wikipedia.org ->
/// en.wikipedia.org` and `http -> https`. Downgrades and cross-site redirects
/// are stopped so discovery cannot be bounced to arbitrary/private targets.
pub(crate) fn redirect_allowed(from: &Url, to: &Url) -> bool {
    if !matches!(to.scheme(), "http" | "https") {
        return false;
    }
    if !to.username().is_empty() || to.password().is_some() {
        return false;
    }
    if from.scheme() == "https" && to.scheme() == "http" {
        return false;
    }
    let (Some(from_host), Some(to_host)) = (from.host_str(), to.host_str()) else {
        return false;
    };
    if private_hostname(to_host) {
        return false;
    }
    let same_site = !host_related(from_host, to_host)
        && registrable_site(from_host).is_some_and(|site| {
            registrable_site(to_host).as_deref() == Some(site.as_str())
        });
    if !host_related(from_host, to_host) && !same_site {
        return false;
    }
    // Custom non-web ports are not followed across hosts/subdomains.
    let from_port = from.port_or_known_default().unwrap_or(80);
    let to_port = to.port_or_known_default().unwrap_or(443);
    let standard = |port: u16| port == 80 || port == 443;
    if !standard(from_port) || !standard(to_port) {
        return from_host.eq_ignore_ascii_case(to_host) && from_port == to_port;
    }
    true
}

fn client() -> Result<reqwest::Client, String> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    let client = build_client()?;
    Ok(CLIENT.get_or_init(|| client).clone())
}

fn build_client() -> Result<reqwest::Client, String> {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        ACCEPT,
        reqwest::header::HeaderValue::from_static(
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.7",
        ),
    );
    headers.insert(
        ACCEPT_LANGUAGE,
        reqwest::header::HeaderValue::from_static("en-US,en;q=0.9"),
    );
    reqwest::Client::builder()
        .user_agent(BROWSER_USER_AGENT)
        .default_headers(headers)
        .timeout(Duration::from_secs(8))
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                return attempt.stop();
            }
            let previous = attempt.previous().last().unwrap_or(attempt.url());
            if redirect_allowed(previous, attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|e| e.to_string())
}

fn normalize_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn skipped(element: &ElementRef<'_>) -> bool {
    if SKIP.contains(&element.value().name()) {
        return true;
    }
    let mut current = element.parent();
    while let Some(node) = current {
        if let Some(element) = ElementRef::wrap(node.clone()) {
            if SKIP.contains(&element.value().name()) {
                return true;
            }
        }
        current = node.parent();
    }
    false
}

/// Words, counting each CJK character as one: those scripts use no spaces.
fn words(text: &str) -> usize {
    let cjk = |c: char| matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}');
    text.split_whitespace()
        .map(|word| match word.chars().filter(|&c| cjk(c)).count() {
            0 => usize::from(word.chars().any(char::is_alphanumeric)),
            many => many,
        })
        .sum()
}

/// Words of the sentences that hold none of the `wall` phrases.
fn words_besides(text: &str, wall: &[&str]) -> usize {
    text.split(['\n', '.', '!', '?'])
        .filter(|sentence| !wall.iter().any(|sign| sentence.contains(sign)))
        .map(words)
        .sum()
}

fn lowered(text: &str) -> String {
    text.to_lowercase().replace('\u{2019}', "'")
}

/// Whether this is a bot check, a demand for JavaScript or consent, a refusal
/// or an empty page instead of the content. A sign alone is not enough: there
/// must also be little else, so that an article about captchas passes.
pub(crate) fn blocked_page(title: &str, text: &str) -> bool {
    if !text.chars().any(char::is_alphanumeric) {
        return true;
    }
    if text.len() > LONGEST_WALL {
        return false;
    }
    let (title, text) = (lowered(title), lowered(text));
    if words(&text) < 8 && ["loading", "please wait"].iter().any(|sign| text.contains(sign)) {
        return true;
    }
    let challenged = WALL_SIGNS.iter().any(|sign| text.contains(sign));
    // Earlier versions kept the markup and scripts of such a page, all on one line.
    let dumped = !text.contains('\n')
        && ["<div", "<span", "_cf_chl_opt"].iter().any(|sign| text.contains(sign));
    if challenged && (dumped || words_besides(&text, &WALL_SIGNS) < 60) {
        return true;
    }
    if WALL_TITLES.iter().any(|sign| title.contains(sign)) && words_besides(&text, &WALL_SIGNS) < 60 {
        return true;
    }
    CONSENT_SIGNS.iter().any(|sign| text.contains(sign)) && words_besides(&text, &CONSENT_WORDS) < 40
}

/// A search passage that is nothing but a wall. Stricter than for a page: a
/// passage is short even when its page is an article.
pub(crate) fn wall_passage(passage: &str) -> bool {
    let text = lowered(passage);
    WALL_SIGNS.iter().any(|sign| text.contains(sign)) && words_besides(&text, &WALL_SIGNS) < 12
}

/// The text of `root` without what `SKIP` names.
fn visible_text(root: ElementRef<'_>) -> String {
    root.descendants()
        .filter_map(|node| {
            let text = node.value().as_text()?;
            let hidden = node
                .ancestors()
                .filter_map(ElementRef::wrap)
                .any(|element| SKIP.contains(&element.value().name()));
            (!hidden).then(|| &**text)
        })
        .collect()
}

pub(crate) struct Extracted {
    pub title: String,
    pub text: String,
    pub hash: String,
}

/// Extracts readable text from an HTML document. Candidate selectors keep
/// paragraph/article structure; navigation and executable content never enter
/// the text returned to callers.
pub(crate) fn extract(html: &str) -> Extracted {
    let document = Html::parse_document(html);
    let title_selector = Selector::parse("title").unwrap();
    let h1_selector = Selector::parse("h1").unwrap();
    let title = document
        .select(&title_selector)
        .next()
        .map(|element| normalize_line(&element.text().collect::<String>()))
        .filter(|title| !title.is_empty())
        .or_else(|| {
            document
                .select(&h1_selector)
                .next()
                .map(|element| normalize_line(&element.text().collect::<String>()))
                .filter(|title| !title.is_empty())
        })
        .unwrap_or_default();

    let keep = Selector::parse("h1, h2, h3, h4, h5, h6, p, li, pre, blockquote").unwrap();
    let article = Selector::parse("article").unwrap();
    let main = Selector::parse("main").unwrap();
    let body = Selector::parse("body").unwrap();
    let root = document
        .select(&article)
        .next()
        .or_else(|| document.select(&main).next())
        .or_else(|| document.select(&body).next());

    let mut lines: Vec<String> = Vec::new();
    if let Some(root) = root {
        for element in root.select(&keep) {
            if skipped(&element) {
                continue;
            }
            let line = normalize_line(&element.text().collect::<String>());
            if !line.is_empty() && lines.last() != Some(&line) {
                lines.push(line);
            }
        }
        if lines.is_empty() {
            let fallback = normalize_line(&visible_text(root));
            if !fallback.is_empty() {
                lines.push(fallback);
            }
        }
    }
    let text: String = lines.join("\n");
    let text: String = text.chars().take(MAX_CHARS).collect();
    Extracted {
        title,
        hash: sha256_hex(&text),
        text,
    }
}

/// Downloads a public page: the address checks, then the read. The caller has
/// asked for consent.
pub(crate) async fn read_url(raw_url: &str) -> Result<FetchedPage, String> {
    let url = Url::parse(raw_url).map_err(|_| "Invalid URL")?;
    // Name resolution blocks.
    let checked = url.clone();
    tauri::async_runtime::spawn_blocking(move || validate_url(&checked))
        .await
        .map_err(|e| e.to_string())??;
    fetch_validated(url).await
}

/// What can be refused without touching the network, so that nobody is asked
/// to allow an address that will not be opened. `read_url` still checks all.
pub(crate) fn refuse_local(url: &Url) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Only http and https URLs can be read".into());
    }
    let host = url.host_str().ok_or("URL has no host")?;
    if private_hostname(host.trim_end_matches('.')) {
        return Err(PRIVATE_ADDRESS.into());
    }
    Ok(())
}

/// Asks for permission only for an address that may be opened.
async fn ask_first<F, Fut>(raw_url: &str, ask: F) -> Result<Url, String>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    let url = Url::parse(raw_url).map_err(|_| "Invalid URL")?;
    refuse_local(&url)?;
    ask(url.to_string()).await?;
    Ok(url)
}

pub(crate) async fn fetch_page(
    app: &tauri::AppHandle,
    raw_url: &str,
    query: &str,
) -> Result<FetchedPage, String> {
    let url = ask_first(raw_url, |url| async move {
        crate::knowledge::models::authorize_async(app, &url, "RESEARCH", query, false, false)
            .await
            .map(|_| ())
    })
    .await?;
    read_url(url.as_str()).await
}

/// Fetches a page whose caller has already obtained authorization (for
/// example the agent's `web_fetch_page` tool). URL validation and SSRF
/// checks still run here.
pub(crate) async fn fetch_page_preauthorized(
    _app: &tauri::AppHandle,
    raw_url: &str,
    _query: &str,
) -> Result<FetchedPage, String> {
    read_url(raw_url).await
}

/// A page that keeps its content back is an error. Parsing is processor work, and a parsed page is many times its size: off the
/// async runtime, one at a time.
pub(crate) async fn parse(body: Vec<u8>) -> Result<Extracted, String> {
    static PARSING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let _turn = PARSING.acquire().await.map_err(|e| e.to_string())?;
    let page = tauri::async_runtime::spawn_blocking(move || extract(&String::from_utf8_lossy(&body)))
        .await
        .map_err(|e| e.to_string())?;
    if blocked_page(&page.title, &page.text) {
        return Err(BLOCKED.into());
    }
    Ok(page)
}

async fn fetch_validated(url: Url) -> Result<FetchedPage, String> {
    let mut response = client()?
        .get(url.clone())
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "SKIPPED: {url} returned HTTP {}; the page could not be read.",
            status.as_u16()
        ));
    }
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    let lower = content_type.to_ascii_lowercase();
    if !(lower.starts_with("text/html") || lower.starts_with("application/xhtml+xml")) {
        return Err(format!(
            "SKIPPED: {url} served {}; Discover reads HTML pages only.",
            if content_type.is_empty() {
                "an unknown content type"
            } else {
                content_type.as_str()
            }
        ));
    }

    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format!("Network error: {e}"))?
    {
        let remaining = MAX_BYTES.saturating_sub(body.len());
        if remaining == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
        if body.len() >= MAX_BYTES {
            break;
        }
    }
    let extracted = parse(body).await?;
    Ok(FetchedPage {
        url: url.to_string(),
        title: if extracted.title.is_empty() {
            url.host_str().unwrap_or_default().to_string()
        } else {
            extracted.title
        },
        text: extracted.text,
        hash: extracted.hash,
        content_type,
        fetched_at: crate::study::now(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_site_and_subdomain_redirects_are_allowed() {
        let cases = [
            ("http://example.com/a", "https://example.com/a"),
            ("https://example.com", "https://www.example.com/"),
            ("https://wikipedia.org/wiki/X", "https://en.wikipedia.org/wiki/X"),
            ("https://en.wikipedia.org/wiki/X", "https://en.m.wikipedia.org/wiki/X"),
            ("http://www.example.com/a", "https://example.com/a"),
        ];
        for (from, to) in cases {
            assert!(
                redirect_allowed(&Url::parse(from).unwrap(), &Url::parse(to).unwrap()),
                "{from} -> {to} should be allowed"
            );
        }
    }

    #[test]
    fn cross_site_downgrade_and_private_redirects_are_rejected() {
        let cases = [
            ("https://example.com/a", "https://evil.example/steal"),
            ("https://example.com/a", "https://example.com.evil.test/"),
            ("https://example.com/a", "http://example.com/a"),
            ("https://example.com/a", "http://127.0.0.1/admin"),
            ("https://example.com/a", "file:///etc/passwd"),
            ("https://example.com/a", "https://user:pass@example.com/"),
        ];
        for (from, to) in cases {
            assert!(
                !redirect_allowed(&Url::parse(from).unwrap(), &Url::parse(to).unwrap()),
                "{from} -> {to} should be rejected"
            );
        }
    }

    #[test]
    fn ssrf_host_classification_rejects_local_and_reserved_ranges() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.1.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "100.64.0.1",
            "192.0.2.10",
            "198.51.100.4",
            "203.0.113.9",
            "198.18.0.1",
            "::1",
            "::",
            "fc00::1",
            "fe80::1",
            "ff02::1",
            "2001:db8::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(
                !is_global_ip(ip.parse().unwrap()),
                "{ip} must be treated as non-public"
            );
        }
        for ip in ["8.8.8.8", "93.184.216.34", "2606:4700:4700::1111"] {
            assert!(
                is_global_ip(ip.parse().unwrap()),
                "{ip} must be treated as public"
            );
        }
    }

    #[test]
    fn private_addresses_are_not_read() {
        for address in ["http://127.0.0.1:8080/", "http://localhost/", "http://[::1]/", "http://192.168.1.1/admin", "file:///etc/passwd"] {
            let refused = tauri::async_runtime::block_on(read_url(address));
            assert!(refused.is_err(), "{address}");
        }
    }

    #[test]
    fn extraction_prefers_article_and_skips_navigation() {
        let html = r#"<html><head><title>  A   title </title></head><body>
            <nav>Ignore this menu</nav><header>Ignore header</header>
            <article><h1>Heading</h1><p>First   paragraph.</p>
            <script>alert(1)</script><p>Second <b>paragraph</b>.</p></article>
            <footer>Ignore footer</footer></body></html>"#;
        let extracted = extract(html);
        assert_eq!(extracted.title, "A title");
        assert!(extracted.text.contains("First paragraph."));
        assert!(extracted.text.contains("Second paragraph."));
        assert!(!extracted.text.contains("Ignore this menu"));
        assert!(!extracted.text.contains("Ignore header"));
        assert!(!extracted.text.contains("alert(1)"));
        assert!(!extracted.text.contains("Ignore footer"));
        assert_eq!(extracted.hash, sha256_hex(&extracted.text));
    }

    const NOSCRIPT_WALL: &str = include_str!("fixtures/noscript-wall.html");
    const BROWSER_CHECK: &str = include_str!("fixtures/browser-check.html");
    const ACCESS_DENIED: &str = include_str!("fixtures/access-denied.html");
    const SHORT_ARTICLE: &str = include_str!("fixtures/short-article.html");
    const CAPTCHA_ARTICLE: &str = include_str!("fixtures/captcha-article.html");

    #[test]
    fn a_page_without_paragraphs_still_leaves_out_code_and_chrome() {
        let html = "<body><nav>Menu</nav><div>Only a div.<script>var hidden = 1;</script>\
            <style>.x{}</style><noscript><b>No script</b></noscript><template>Later</template></div></body>";
        assert_eq!(extract(html).text, "Only a div.");
    }

    #[test]
    fn walls_and_empty_pages_are_refused_and_articles_are_read() {
        let read = |html: &str| tauri::async_runtime::block_on(parse(html.as_bytes().to_vec())).map(|page| page.text);
        let cookie_wall = "<title>Before you continue</title><body><p>Before you continue.</p>\
            <p>We use cookies and data to deliver our services. If you accept all, we also show personalised ads.</p>\
            <p>Reject all or manage your privacy settings.</p></body>";
        let empty = "<title>App</title><body><div id=\"root\"></div><script>boot()</script></body>";
        let loading = "<body><div>Loading, please wait</div></body>";
        for html in [NOSCRIPT_WALL, BROWSER_CHECK, ACCESS_DENIED, cookie_wall, empty, loading] {
            assert_eq!(read(html).err().as_deref(), Some(BLOCKED), "{html}");
        }
        assert!(read(SHORT_ARTICLE).unwrap().contains("Sunday afternoons"));
        assert!(read(CAPTCHA_ARTICLE).unwrap().contains("paid solving services"));
        assert!(read("<body><p>\u{8fd9}\u{662f}\u{4e00}\u{7bc7}\u{77ed}\u{6587}\u{7ae0}\u{3002}</p></body>").is_ok());
    }

    #[test]
    fn a_wall_kept_by_an_earlier_version_is_recognised() {
        let old = "<div class=\"noscript-container\"> <h1>JavaScript is disabled in your browser.</h1> </div> \
            A required part of this site couldn\u{2019}t load. function loadScript(src) { return new Promise(function (resolve, reject) \
            { var script = document.createElement('script'); script.onload = resolve; script.onerror = reject; script.src = src; \
            document.body.appendChild(script); var one two three four five six seven eight nine ten eleven twelve thirteen \
            fourteen fifteen sixteen seventeen eighteen nineteen twenty more words of script here and there }); }";
        assert!(blocked_page("", old));
        assert!(!blocked_page("A title", "body"));
    }

    #[test]
    fn no_permission_is_asked_for_an_address_that_will_not_be_opened() {
        let asked = std::cell::Cell::new(0);
        let ask = |address: &str| {
            tauri::async_runtime::block_on(ask_first(address, |_| {
                asked.set(asked.get() + 1);
                async { Ok(()) }
            }))
        };
        for address in [
            "http://192.168.1.1/", "http://10.0.0.5/admin", "http://127.0.0.1:8080/", "http://localhost/",
            "http://localhost./", "http://[::1]/", "http://printer.local/", "https://db.internal/", "http://2130706433/",
        ] {
            assert_eq!(ask(address).err().as_deref(), Some(PRIVATE_ADDRESS), "{address}");
        }
        assert!(ask("file:///etc/passwd").is_err());
        assert!(ask("not an address").is_err());
        assert_eq!(asked.get(), 0);
        assert!(ask("https://example.com/a").is_ok());
        assert_eq!(asked.get(), 1);
    }
}
