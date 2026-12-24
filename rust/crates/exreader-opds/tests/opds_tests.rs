// SPDX-License-Identifier: MIT

//! Integration tests mirroring `tests/test_opds.c`.

use exreader_core::error::Status;
use exreader_opds::{expand_search_url, parse_opds, parse_opensearch, resolve_url};

const FEED_HEAD: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
    "<feed xmlns=\"http://www.w3.org/2005/Atom\" xmlns:dcterms=\"http://purl.org/dc/terms/\">"
);

#[test]
fn parses_acquisition_xml_base_and_limits() {
    let acquisition = format!(
        "{FEED_HEAD}\
         <title>Fiction</title><dcterms:title>ignored</dcterms:title>\
         <link rel=\"next\" href=\"page2.xml?x=1&amp;y=2\"/>\
         <link rel=\"search\" type=\"application/atom+xml\" href=\"/search?q={{searchTerms}}\"/>\
         <entry><title>Alpha</title><author><name>A. One</name></author><author><name>B. Two</name></author>\
         <summary>Short &amp; sweet</summary><content type=\"text\">ignored when summary exists</content>\
         <link rel=\"http://opds-spec.org/acquisition\" type=\"application/pdf\" href=\"/files/a.pdf\"/>\
         <link rel=\"http://opds-spec.org/acquisition/open-access\" type=\"application/epub+zip\" href=\"../files/a.epub\" length=\"1234\"/>\
         <link rel=\"http://opds-spec.org/acquisition\" type=\"application/epub+zip\" href=\"/files/second.epub\"/>\
         <link rel=\"http://opds-spec.org/image/thumbnail\" href=\"t.jpg\"/>\
         <link rel=\"http://opds-spec.org/image\" href=\"c.jpg\"/></entry>\
         <entry><title>Beta</title><link rel=\"http://opds-spec.org/acquisition\" type=\"application/octet-stream\" href=\"b.mobi\"/>\
         <link rel=\"http://opds-spec.org/image/thumbnail\" href=\"data:image/png;base64,AAAA\"/>\
         <link rel=\"http://opds-spec.org/image/thumbnail\" href=\"bt.jpg\"/></entry>\
         <entry><title>Gamma</title><link rel=\"subsection\" type=\"application/atom+xml;profile=opds-catalog\" href=\"gamma.opds\"/>\
         <link rel=\"related\" type=\"application/atom+xml\" href=\"author.opds\"/>\
         <content type=\"xhtml\"><div xmlns=\"http://www.w3.org/1999/xhtml\"><p>One</p><p>Two</p></div></content></entry>\
         </feed>"
    );
    let base = Some("https://example.org/cat/root/feed.xml");
    let f = parse_opds(acquisition.as_bytes(), base).expect("valid acquisition feed");
    assert_eq!(f.title.as_deref(), Some("Fiction"));
    assert_eq!(
        f.next_url.as_deref(),
        Some("https://example.org/cat/root/page2.xml?x=1&y=2")
    );
    assert_eq!(
        f.search_template.as_deref(),
        Some("https://example.org/search?q={searchTerms}")
    );
    assert_eq!(f.entries.len(), 3);
    assert_eq!(f.entries[0].title.as_deref(), Some("Alpha"));
    assert_eq!(f.entries[0].author.as_deref(), Some("A. One, B. Two"));
    assert_eq!(f.entries[0].summary.as_deref(), Some("Short & sweet"));
    assert_eq!(f.entries[0].format.as_deref(), Some("epub"));
    assert_eq!(f.entries[0].size, 1234);
    assert_eq!(
        f.entries[0].download_url.as_deref(),
        Some("https://example.org/cat/files/a.epub")
    );
    assert_eq!(
        f.entries[0].cover_url.as_deref(),
        Some("https://example.org/cat/root/c.jpg")
    );
    assert!(f.entries[0].detail_url.is_none());
    assert_eq!(f.entries[1].format.as_deref(), Some("mobi"));
    assert_eq!(
        f.entries[1].cover_url.as_deref(),
        Some("https://example.org/cat/root/bt.jpg")
    );
    assert!(f.entries[1].author.is_none());
    assert!(f.entries[2].download_url.is_none() && f.entries[2].cover_url.is_none());
    assert_eq!(
        f.entries[2].detail_url.as_deref(),
        Some("https://example.org/cat/root/gamma.opds")
    );
    assert_eq!(f.entries[2].summary.as_deref(), Some("One\nTwo"));

    let xml_base = "<feed xmlns=\"http://www.w3.org/2005/Atom\" xml:base=\"/files/\">\
        <entry xml:base=\"editions/\"><title>One</title>\
        <link rel=\"http://opds-spec.org/acquisition\" href=\"one.epub\" xml:base=\"epub/\"/>\
        <link rel=\"http://opds-spec.org/image\" href=\"cover.jpg\"/></entry>\
        <entry><title>Two</title><link rel=\"http://opds-spec.org/acquisition\" href=\"two.epub\"/></entry>\
        <link rel=\"next\" href=\"next.xml\"/></feed>";
    let f = parse_opds(xml_base.as_bytes(), base).expect("valid xml:base feed");
    assert_eq!(f.entries.len(), 2);
    assert_eq!(
        f.entries[0].download_url.as_deref(),
        Some("https://example.org/files/editions/epub/one.epub")
    );
    assert_eq!(
        f.entries[0].cover_url.as_deref(),
        Some("https://example.org/files/editions/cover.jpg")
    );
    assert_eq!(
        f.entries[1].download_url.as_deref(),
        Some("https://example.org/files/two.epub")
    );
    assert_eq!(
        f.next_url.as_deref(),
        Some("https://example.org/files/next.xml")
    );

    let mut deep = String::from(FEED_HEAD);
    for _ in 0..64 {
        deep.push_str("<x xml:base=\"x/\">");
    }
    assert_eq!(
        parse_opds(deep.as_bytes(), base).unwrap_err().status,
        Status::Limit
    );

    let broken = format!("{FEED_HEAD}<entry xml:base=\"files/\"><title>x</feed>");
    let err = parse_opds(broken.as_bytes(), base).unwrap_err();
    assert_eq!(err.status, Status::Format);
    assert!(err.message.contains("Malformed"));

    let err = parse_opds(b"<html><body/></html>", base).unwrap_err();
    assert_eq!(err.status, Status::Format);
    assert!(err.message.contains("Not an OPDS"));

    assert_eq!(parse_opds(b"", base).unwrap_err().status, Status::Format);
}

#[test]
fn opensearch_templates_and_rfc3986_resolution() {
    let search = "<?xml version=\"1.0\"?><OpenSearchDescription xmlns=\"http://a9.com/-/spec/opensearch/1.1/\">\
        <Url type=\"text/html\" template=\"http://h/html?q={searchTerms}\"/>\
        <Url type=\"application/atom+xml\" template=\"/plain?q={searchTerms}\"/>\
        <Url type=\"application/atom+xml;profile=opds-catalog\" template=\"/opds?q={searchTerms}&amp;p={startPage?}\"/>\
        </OpenSearchDescription>";
    let url = parse_opensearch(search.as_bytes(), Some("https://example.org/osd.xml")).unwrap();
    assert_eq!(
        url,
        "https://example.org/opds?q={searchTerms}&p={startPage?}"
    );
    assert_eq!(
        expand_search_url(&url, "a b&c/\u{00fc}").unwrap(),
        "https://example.org/opds?q=a%20b%26c%2F%C3%BC&p="
    );
    assert_eq!(
        expand_search_url(&url, "").unwrap_err().status,
        Status::Argument
    );
    assert_eq!(
        expand_search_url("https://h/x?q=1", "a")
            .unwrap_err()
            .status,
        Status::Format
    );
    assert_eq!(
        parse_opensearch(b"<a/>", Some("https://example.org/osd.xml"))
            .unwrap_err()
            .status,
        Status::Format
    );

    let cases = [
        ("g", "http://a/b/c/g"),
        ("./g", "http://a/b/c/g"),
        ("g/", "http://a/b/c/g/"),
        ("/g", "http://a/g"),
        ("//g", "http://g"),
        ("?y", "http://a/b/c/d;p?y"),
        ("g?y", "http://a/b/c/g?y"),
        ("#s", "http://a/b/c/d;p?q#s"),
        ("", "http://a/b/c/d;p?q"),
        (".", "http://a/b/c/"),
        ("..", "http://a/b/"),
        ("../g", "http://a/b/g"),
        ("../../g", "http://a/g"),
        ("../../../g", "http://a/g"),
        ("g.", "http://a/b/c/g."),
        ("https://z/x", "https://z/x"),
        ("g;x?y#s", "http://a/b/c/g;x?y#s"),
    ];
    for (reference, want) in cases {
        assert_eq!(
            resolve_url(Some("http://a/b/c/d;p?q"), reference).unwrap(),
            want,
            "resolve {reference}"
        );
    }
    assert_eq!(
        resolve_url(Some("relative"), "x").unwrap_err().status,
        Status::Argument
    );
    assert_eq!(
        resolve_url(Some("http://host"), "x").unwrap(),
        "http://host/x"
    );
}

#[test]
fn author_cap_dtd_and_opensearch_depth() {
    let mut xml = format!("{FEED_HEAD}<entry><title>Many</title><author>");
    for _ in 0..200_000 {
        xml.push_str("<name>ab</name>");
    }
    xml.push_str("</author></entry></feed>");
    let f = parse_opds(xml.as_bytes(), Some("http://h/")).unwrap();
    assert_eq!(f.entries.len(), 1);
    let author = f.entries[0].author.as_deref().unwrap();
    assert!(author.len() <= 64 * 1024);
    assert!(author.starts_with("ab, ab, "));

    let dtd_feed = "<?xml version=\"1.0\"?><!DOCTYPE feed [<!ENTITY t \"Declared\">]>\
        <feed xmlns=\"http://www.w3.org/2005/Atom\"><title>&t;</title></feed>";
    assert_eq!(
        parse_opds(dtd_feed.as_bytes(), Some("http://h/"))
            .unwrap_err()
            .status,
        Status::Format
    );
    let dtd_search = "<?xml version=\"1.0\"?><!DOCTYPE d [<!ENTITY t \"x\">]>\
        <OpenSearchDescription xmlns=\"http://a9.com/-/spec/opensearch/1.1/\">\
        <Url type=\"application/atom+xml\" template=\"/q?{searchTerms}&amp;t;\"/></OpenSearchDescription>";
    assert_eq!(
        parse_opensearch(dtd_search.as_bytes(), Some("http://h/"))
            .unwrap_err()
            .status,
        Status::Format
    );

    let mut deep_search =
        String::from("<OpenSearchDescription xmlns=\"http://a9.com/-/spec/opensearch/1.1/\">");
    for _ in 0..100 {
        deep_search.push_str("<a>");
    }
    for _ in 0..100 {
        deep_search.push_str("</a>");
    }
    deep_search.push_str("</OpenSearchDescription>");
    assert_eq!(
        parse_opensearch(deep_search.as_bytes(), Some("http://h/"))
            .unwrap_err()
            .status,
        Status::Limit
    );
}
