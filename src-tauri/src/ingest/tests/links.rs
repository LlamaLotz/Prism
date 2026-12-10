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
