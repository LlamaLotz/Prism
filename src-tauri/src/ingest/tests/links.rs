use prism_ingest::web;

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
