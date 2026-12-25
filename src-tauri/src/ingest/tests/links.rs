use prism_ingest::web;
use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
};
use url::Url;

#[test]
fn wikipedia_citation_html_has_no_wiki_link() {
    let markdown = web::markdown(
        "<html><head><title>Citation</title></head><body><article><p>Fact<a href=\"#cite_note-1\">[1]</a></p></article></body></html>",
    );
    assert!(!markdown.contains("[["), "{markdown}");
    assert!(markdown.contains("[1]"), "{markdown}");
}

#[test]
fn citation_markdown_becomes_ordinary_link() {
    assert_eq!(
        web::sanitize_markdown_links(
            "Fact.[[1]](https://x#cite_note-1) and [[Real Note]]"
        ),
        "Fact.[1](https://x#cite_note-1) and [[Real Note]]"
    );
}

#[test]
fn unsafe_schemes_are_stripped() {
    assert_eq!(
        web::sanitize_markdown_links("[x](javascript:alert(1))"),
        "[x]"
    );
    assert_eq!(
        web::sanitize_markdown_links("[[1]](data:text/html;base64,AAAA)"),
        "[1]"
    );
    assert_eq!(
        web::sanitize_markdown_links("[x](VBScript:msgbox(1))"),
        "[x]"
    );
}

#[test]
fn safe_links_and_wiki_links_are_preserved() {
    let markdown = "[x](https://example.test/a_(b)) and [[Real Note]]";
    assert_eq!(web::sanitize_markdown_links(markdown), markdown);
}

#[test]
fn wikipedia_chrome_selectors_are_stripped_at_ingest() {
    let html = r#"
    <html><head><title>Bach</title></head><body>
      <main>
        <header>VECTOR-HEADER-CHROME</header>
        <div id="mw-navigation">MW-NAVIGATION-CHROME</div>
        <h1>Johann Sebastian Bach</h1>
        <p>Bach was a German composer.<span class="mw-editsection">[edit]</span><sup class="reference">[1]</sup></p>
        <aside>ASIDE-CHROME</aside>
        <table class="infobox"><tr><td>INFOBOX-CHROME</td></tr></table>
        <div class="hatnote">HATNOTE-CHROME</div>
        <div id="toc" class="toc">TOC-CHROME</div>
        <div class="navbox"><table><tr><td>v · t · e NAVBOX-CHROME</td></tr></table></div>
        <div class="reflist"><ol><li>REFLIST-CHROME</li></ol></div>
        <p>His cantatas include BWV 110.</p>
        <div class="printfooter">PRINTFOOTER-CHROME</div>
        <div class="catlinks">CATLINKS-CHROME</div>
      </main>
    </body></html>
    "#;
    let markdown = web::markdown(html);
    for chrome in [
        "VECTOR-HEADER-CHROME",
        "MW-NAVIGATION-CHROME",
        "ASIDE-CHROME",
        "INFOBOX-CHROME",
        "HATNOTE-CHROME",
        "TOC-CHROME",
        "NAVBOX-CHROME",
        "REFLIST-CHROME",
        "PRINTFOOTER-CHROME",
        "CATLINKS-CHROME",
        "[edit]",
    ] {
        assert!(
            !markdown.contains(chrome),
            "{chrome} leaked into web clip output:\n{markdown}"
        );
    }
    assert!(markdown.contains("Johann Sebastian Bach"), "{markdown}");
    assert!(markdown.contains("Bach was a German composer."), "{markdown}");
    assert!(markdown.contains("BWV 110"), "{markdown}");
}

#[test]
fn extended_boilerplate_selectors_are_stripped() {
    let html = r#"
    <html><head><title>Article</title></head><body>
      <main>
        <p>Real article prose survives this filter.</p>
        <form>FORM-CHROME</form>
        <dialog>DIALOG-CHROME</dialog>
        <div role="navigation">ROLE-NAV-CHROME</div>
        <div role="banner">ROLE-BANNER-CHROME</div>
        <div role="contentinfo">ROLE-CONTENTINFO-CHROME</div>
        <div aria-hidden="true">ARIA-HIDDEN-CHROME</div>
        <div class="sidebar">SIDEBAR-CHROME</div>
        <div class="menu">MENU-CHROME</div>
        <div class="navbar">NAVBAR-CHROME</div>
        <div class="breadcrumb">BREADCRUMB-CHROME</div>
        <div class="cookie-banner">COOKIE-CHROME</div>
        <div class="newsletter">NEWSLETTER-CHROME</div>
        <div class="comments">COMMENTS-CHROME</div>
        <div class="share">SHARE-CHROME</div>
        <div class="related-posts">RELATED-CHROME</div>
      </main>
    </body></html>
    "#;
    let markdown = web::markdown(html);
    for chrome in [
        "FORM-CHROME",
        "DIALOG-CHROME",
        "ROLE-NAV-CHROME",
        "ROLE-BANNER-CHROME",
        "ROLE-CONTENTINFO-CHROME",
        "ARIA-HIDDEN-CHROME",
        "SIDEBAR-CHROME",
        "MENU-CHROME",
        "NAVBAR-CHROME",
        "BREADCRUMB-CHROME",
        "COOKIE-CHROME",
        "NEWSLETTER-CHROME",
        "COMMENTS-CHROME",
        "SHARE-CHROME",
        "RELATED-CHROME",
    ] {
        assert!(
            !markdown.contains(chrome),
            "{chrome} leaked into web clip output:\n{markdown}"
        );
    }
    assert!(markdown.contains("Real article prose survives this filter."));
}

#[test]
fn candidate_url_filtering_strips_tracking_and_rejects_chrome_and_assets() {
    let base = Url::parse("https://example.test/guide/start").unwrap();
    let ok = web::filter_candidate_url(
        &base,
        "/articles/cells?utm_source=feed&id=7&fbclid=x#section",
    )
    .expect("clean same-host article URL");
    assert_eq!(ok.as_str(), "https://example.test/articles/cells?id=7");
    assert!(web::filter_candidate_url(&base, "https://other.test/article").is_none());
    assert!(web::filter_candidate_url(&base, "mailto:a@example.test").is_none());
    assert!(web::filter_candidate_url(&base, "#only-fragment").is_some());
    assert!(web::filter_candidate_url(&base, "javascript:alert(1)").is_none());
    for path in [
        "/login",
        "/signup",
        "/register",
        "/privacy",
        "/terms",
        "/cookie-policy",
        "/pricing",
        "/cart",
        "/search?q=x",
        "/tag/biology",
        "/author/me",
        "/wp-admin/options",
        "/account/settings",
        "/legal/notice",
        "/auth/callback",
    ] {
        assert!(
            web::filter_candidate_url(&base, path).is_none(),
            "{path} should be rejected"
        );
    }
    for path in [
        "/style.css",
        "/app.js",
        "/logo.svg",
        "/archive.zip",
        "/favicon.ico",
        "/font.woff2",
        "/font.woff",
        "/photo.png",
        "/photo.jpg",
        "/paper.pdf",
    ] {
        assert!(
            web::filter_candidate_url(&base, path).is_none(),
            "{path} should be rejected"
        );
    }
}

#[test]
fn minimum_content_and_link_list_gates_reject_thin_and_directory_pages() {
    let prose = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu ".repeat(12);
    assert!(web::page_word_count(&prose) >= web::MIN_CRAWL_WORDS);
    assert!(web::is_meaningful_page(&prose));
    let thin = "Only a handful of words here.";
    assert!(!web::is_meaningful_page(thin));

    let mut directory = format!("{prose}\n\n");
    for index in 0..12 {
        directory.push_str(&format!("- [Page {index}](https://example.test/p{index})\n"));
    }
    assert!(web::page_word_count(&directory) >= web::MIN_CRAWL_WORDS);
    assert!(
        web::link_list_ratio(&directory) > web::MAX_LINK_LIST_RATIO,
        "ratio was {}",
        web::link_list_ratio(&directory)
    );
    assert!(
        !web::is_meaningful_page(&directory),
        "link-list directory page should be rejected"
    );
}

#[test]
fn candidate_links_prefer_main_and_skip_nav_fallback() {
    let base = Url::parse("https://example.test/seed").unwrap();
    let html = r#"
      <html><body>
        <nav><a href="/nav-only">Nav</a></nav>
        <main>
          <a href="/a">A</a>
          <a href="/b?utm_source=x">B</a>
        </main>
      </body></html>
    "#;
    let links = web::extract_candidate_links(html, &base);
    let urls: Vec<String> = links.iter().map(|url| url.to_string()).collect();
    assert_eq!(
        urls,
        vec![
            "https://example.test/a".to_string(),
            "https://example.test/b".to_string()
        ]
    );
    let fallback = r#"
      <html><body>
        <nav><a href="/nav-only">Nav</a></nav>
        <aside><a href="/aside-only">Aside</a></aside>
        <div class="sidebar"><a href="/sidebar-only">Sidebar</a></div>
        <p>Body prose with a <a href="/real">real link</a>.</p>
      </body></html>
    "#;
    let links = web::extract_candidate_links(fallback, &base);
    let urls: Vec<String> = links.iter().map(|url| url.to_string()).collect();
    assert_eq!(urls, vec!["https://example.test/real".to_string()]);
}

#[test]
fn tfidf_fallback_prefers_topically_overlapping_pages() {
    let seed = "Mitochondria produce ATP through oxidative phosphorylation in cells.";
    let related =
        "Oxidative phosphorylation inside mitochondria generates ATP for cellular work.";
    let unrelated = "The Roman empire built roads and aqueducts across the Mediterranean.";
    let scores = web::tfidf_similarities(seed, &[related, unrelated]);
    assert_eq!(scores.len(), 2);
    assert!(
        scores[0] > scores[1],
        "related {} should beat unrelated {}",
        scores[0],
        scores[1]
    );
    assert!(scores[0] >= web::TFIDF_SIMILARITY_THRESHOLD);
    assert!(scores[1] < web::TFIDF_SIMILARITY_THRESHOLD);
}

#[test]
fn discover_meaningful_sublinks_fetches_filters_and_ranks_candidates() {
    let prose = "mitochondria atp oxidative phosphorylation cellular energy metabolism ".repeat(20);
    let good_page = format!(
        "<html><head><title>Mitochondria ATP</title></head><body><main><h1>Mitochondria ATP</h1><p>{prose}</p></main></body></html>"
    );
    let thin_page = "<html><head><title>Thin</title></head><body><main><p>Too short.</p></main></body></html>";
    let mut directory = format!("<html><head><title>Index</title></head><body><main><p>{prose}</p><ul>");
    for index in 0..12 {
        directory.push_str(&format!("<li><a href=\"/p{index}\">Page {index}</a></li>"));
    }
    directory.push_str("</ul></main></body></html>");
    let seed_html = "<html><head><title>Seed</title></head><body><main><p>Seed introduction to mitochondria and ATP.</p><a href=\"/good\">Good</a><a href=\"/thin\">Thin</a><a href=\"/index\">Index</a></main></body></html>";
    let pages = std::collections::HashMap::from([
        ("/good".to_string(), good_page),
        ("/thin".to_string(), thin_page.to_string()),
        ("/index".to_string(), directory),
    ]);
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = server.local_addr().unwrap();
    let handle = thread::spawn(move || {
        for _ in 0..3 {
            let (mut stream, _) = server.accept().unwrap();
            let mut request = [0; 4096];
            let n = stream.read(&mut request).unwrap();
            let path = String::from_utf8_lossy(&request[..n])
                .split_whitespace()
                .nth(1)
                .unwrap_or("/")
                .to_string();
            let content = pages.get(&path).cloned().unwrap_or_default();
            let status = if pages.contains_key(&path) {
                "200 OK"
            } else {
                "404 Not Found"
            };
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{content}",
                content.len()
            );
            stream.write_all(reply.as_bytes()).unwrap();
        }
    });
    let seed_url = format!("http://{address}/seed");
    let found = web::discover_meaningful_sublinks(&seed_url, seed_html, 15).unwrap();
    handle.join().unwrap();
    assert_eq!(found.len(), 1, "only the meaningful candidate should survive");
    assert!(found[0].url.ends_with("/good"));
    assert!(found[0].score >= web::TFIDF_SIMILARITY_THRESHOLD);
    assert!(found[0].markdown.contains("oxidative phosphorylation"));
}
