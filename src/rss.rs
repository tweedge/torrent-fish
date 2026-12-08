// RSS/Atom feed support: fetch a feed, pull out its .torrent enclosure URLs,
// and track which torrents each feed currently advertises so the caller can add
// new ones and drop vanished ones. Parsing and URL/state bookkeeping are pure
// and unit-tested; only `fetch` touches the network.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::time::Duration;

/// One torrent discovered in a feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedItem {
    pub title: String,
    pub torrent_url: String,
}

/// GET `url`, returning the body on a 2xx response. Bounded by `timeout` and a
/// 16 MiB body cap so a broken or hostile server cannot hang or exhaust us.
/// `proxy` is an optional `http://host:port` (or socks) URL.
pub fn fetch(url: &str, timeout: Duration, proxy: Option<&str>) -> Result<Vec<u8>, String> {
    let mut builder = ureq::AgentBuilder::new()
        .timeout(timeout)
        .user_agent(concat!(
            "torrent-fish/",
            env!("CARGO_PKG_VERSION"),
            " (https://torrent.fish/)"
        ))
        .redirects(5);
    // ureq 2.x does not auto-select native-tls; configure it explicitly so
    // HTTPS works while reusing the system OpenSSL libtorrent already links.
    if let Ok(connector) = native_tls::TlsConnector::new() {
        builder = builder.tls_connector(std::sync::Arc::new(connector));
    }
    if let Some(proxy) = proxy {
        let proxy = ureq::Proxy::new(proxy).map_err(|e| format!("proxy {proxy}: {e}"))?;
        builder = builder.proxy(proxy);
    }
    let agent = builder.build();
    let response = agent.get(url).call().map_err(|e| format!("{e}"))?;
    let status = response.status();
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status}"));
    }
    const MAX_BODY: u64 = 16 * 1024 * 1024;
    let mut body = Vec::new();
    response
        .into_reader()
        .take(MAX_BODY)
        .read_to_end(&mut body)
        .map_err(|e| format!("reading body: {e}"))?;
    Ok(body)
}

/// Download and parse a feed, resolving relative torrent URLs against it.
pub fn load_feed(
    url: &str,
    timeout: Duration,
    proxy: Option<&str>,
) -> Result<Vec<FeedItem>, String> {
    let body = fetch(url, timeout, proxy)?;
    let mut items = parse_feed(&body)?;
    for item in &mut items {
        item.torrent_url = resolve_url(url, &item.torrent_url);
    }
    Ok(items)
}

/// Extract torrent items from an RSS 2.0 or Atom document.
///
/// An `<item>`/`<entry>` is a torrent if it has an `<enclosure>`/`<link>` whose
/// `type` is `application/x-bittorrent` or whose URL ends in `.torrent`.
pub fn parse_feed(xml: &[u8]) -> Result<Vec<FeedItem>, String> {
    use quick_xml::events::Event;
    use quick_xml::Reader;

    let mut reader = Reader::from_reader(xml);
    reader.config_mut().check_end_names = true;

    let mut items = Vec::new();
    let mut buf = Vec::new();
    let mut in_item = false;
    let mut title = String::new();
    let mut torrent_url: Option<String> = None;
    let mut depth: u32 = 0;

    loop {
        let event = reader
            .read_event_into(&mut buf)
            .map_err(|e| format!("xml parse error: {e}"))?;
        match event {
            Event::Start(ref e) => {
                depth += 1;
                let name = e.local_name();
                let name = name.as_ref();
                if name == "item" || name == "entry" {
                    in_item = true;
                    title.clear();
                    torrent_url = None;
                } else if in_item && (name == "enclosure" || name == "link") {
                    if let Some(url) = torrent_url_of(e)? {
                        torrent_url = Some(url);
                    }
                } else if in_item && name == "title" {
                    title = read_text(&mut reader, &mut buf, &mut depth)?;
                }
            }
            Event::Empty(ref e) => {
                let name = e.local_name();
                let name = name.as_ref();
                if in_item && (name == "enclosure" || name == "link") {
                    if let Some(url) = torrent_url_of(e)? {
                        torrent_url = Some(url);
                    }
                }
            }
            Event::End(ref e) => {
                depth = depth.saturating_sub(1);
                let name = e.local_name();
                let name = name.as_ref();
                if (name == "item" || name == "entry") && in_item {
                    if let Some(url) = torrent_url.take() {
                        let title = if title.trim().is_empty() {
                            url.clone()
                        } else {
                            title.trim().to_string()
                        };
                        items.push(FeedItem {
                            title,
                            torrent_url: url,
                        });
                    }
                    in_item = false;
                    title.clear();
                }
            }
            Event::Eof => {
                if depth > 0 {
                    return Err("xml parse error: unexpected end of input".to_string());
                }
                break;
            }
            _ => {}
        }
        buf.clear();
    }
    Ok(items)
}

/// If this tag is a torrent enclosure/link, return its URL.
fn torrent_url_of(e: &quick_xml::events::BytesStart<'_>) -> Result<Option<String>, String> {
    let Some(url) = attr(e, "url")?.or(attr(e, "href")?) else {
        return Ok(None);
    };
    let is_torrent = attr(e, "type")?
        .map(|t| t.eq_ignore_ascii_case("application/x-bittorrent"))
        .unwrap_or(false)
        || is_torrent_url(&url);
    Ok(is_torrent.then_some(url))
}

fn is_torrent_url(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.trim_end_matches('/')
        .to_ascii_lowercase()
        .ends_with(".torrent")
}

fn attr(e: &quick_xml::events::BytesStart<'_>, name: &str) -> Result<Option<String>, String> {
    for a in e.attributes().with_checks(false) {
        let a = a.map_err(|err| format!("bad attribute: {err}"))?;
        if a.key.local_name().as_ref().eq_ignore_ascii_case(name) {
            // Decode the entities we understand and leave unknown/HTML entities
            // (e.g. &nbsp;) literal, rather than failing the whole feed. This
            // keeps query-string URLs with a stray bad entity working: the valid
            // `&amp;` still becomes `&`, only `&nbsp;` stays escaped.
            return Ok(Some(unescape_tolerant(&a.value)));
        }
    }
    Ok(None)
}

/// Decode XML character references and the five predefined entities, emitting
/// anything unrecognized (unknown named entities, out-of-range numeric refs,
/// malformed references) literally instead of failing. This is deliberately
/// lenient because real feeds routinely contain HTML entities that are not
/// valid XML.
fn unescape_tolerant(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'&' {
            // Copy this UTF-8 codepoint whole (never split multibyte chars).
            let ch = raw[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        // Find the terminating ';' within a short window.
        let start = i + 1;
        let semi = raw[start..]
            .char_indices()
            .take_while(|(_, c)| c.is_ascii_alphanumeric() || *c == '#')
            .last()
            .map(|(off, c)| start + off + c.len_utf8())
            .filter(|&end| end < bytes.len() && bytes[end] == b';');
        let Some(semi) = semi else {
            // Not a well-formed reference: emit the '&' literally.
            out.push('&');
            i += 1;
            continue;
        };
        let name = &raw[start..semi];
        let decoded = decode_reference(name);
        match decoded {
            Some(s) => out.push_str(&s),
            None => {
                // Unknown: keep the raw `&name;` text.
                out.push('&');
                out.push_str(name);
                out.push(';');
            }
        }
        i = semi + 1;
    }
    out
}

/// Resolve a single entity name (the text between `&` and `;`). Returns the
/// replacement string, or `None` if the reference is unknown or invalid.
fn decode_reference(name: &str) -> Option<String> {
    if let Some(num) = name.strip_prefix('#') {
        let code = if let Some(hex) = num.strip_prefix(['x', 'X']) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            num.parse::<u32>().ok()?
        };
        // Reject anything that is not a valid Unicode scalar value.
        return char::from_u32(code).map(|c| c.to_string());
    }
    quick_xml::escape::resolve_predefined_entity(name).map(|s| s.to_string())
}

fn read_text(
    reader: &mut quick_xml::Reader<&[u8]>,
    buf: &mut Vec<u8>,
    depth: &mut u32,
) -> Result<String, String> {
    use quick_xml::events::Event;
    let start = *depth; // the <title> start already counted
    let mut out = String::new();
    loop {
        match reader
            .read_event_into(buf)
            .map_err(|e| format!("xml parse error: {e}"))?
        {
            Event::Text(ref t) => {
                out.push_str(&t.xml_content(quick_xml::XmlVersion::Implicit1_0));
            }
            Event::GeneralRef(ref r) => {
                // Decode predefined entities and numeric character references;
                // emit anything else (unknown names, invalid numeric refs)
                // literally rather than failing the whole feed on one odd title.
                let name = r.xml10_content();
                match decode_reference(&name) {
                    Some(s) => out.push_str(&s),
                    None => {
                        out.push('&');
                        out.push_str(&name);
                        out.push(';');
                    }
                }
            }
            Event::CData(ref t) => {
                out.push_str(&t.xml_content(quick_xml::XmlVersion::Implicit1_0));
            }
            Event::Start(_) => *depth += 1,
            Event::End(_) => {
                *depth = depth.saturating_sub(1);
                if *depth < start {
                    break;
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    Ok(out)
}

/// Resolve a possibly-relative torrent URL against the feed's own URL.
pub fn resolve_url(feed_url: &str, torrent_url: &str) -> String {
    if has_scheme(torrent_url) {
        return torrent_url.to_string();
    }
    let Some((scheme, rest)) = feed_url.split_once("://") else {
        return torrent_url.to_string();
    };
    let origin_end = rest.find('/').unwrap_or(rest.len());
    let origin = &rest[..origin_end];
    if torrent_url.starts_with('/') {
        format!("{scheme}://{origin}{torrent_url}")
    } else {
        let dir = match rest[origin_end..].rfind('/') {
            Some(i) => &rest[origin_end..][..=i],
            None => "/",
        };
        format!("{scheme}://{origin}{dir}{torrent_url}")
    }
}

fn has_scheme(url: &str) -> bool {
    match url.split_once("://") {
        Some((scheme, _)) => {
            !scheme.is_empty()
                && scheme
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        }
        None => false,
    }
}

/// Tracks what each feed currently advertises. This is the bit worth keeping
/// straight: a feed that fails to refresh keeps its last good set (preserving
/// torrents on transient errors), while a feed that succeeds replaces its set,
/// and the union across feeds is what should be served.
#[derive(Debug, Default, Clone)]
pub struct FeedStore {
    feeds: BTreeMap<String, BTreeMap<String, (String, String)>>,
}

impl FeedStore {
    pub fn new(feed_urls: &[String]) -> Self {
        let mut feeds = BTreeMap::new();
        for url in feed_urls {
            feeds.entry(url.clone()).or_default();
        }
        FeedStore { feeds }
    }

    pub fn feed_urls(&self) -> Vec<String> {
        self.feeds.keys().cloned().collect()
    }

    /// Replace what `feed_url` advertises: `known` maps torrent_url -> (infohash, title).
    pub fn replace(&mut self, feed_url: &str, known: BTreeMap<String, (String, String)>) {
        self.feeds.insert(feed_url.to_string(), known);
    }

    /// What a feed currently advertises, so unchanged torrents can be reused
    /// without re-downloading them.
    pub fn known(&self, feed_url: &str) -> BTreeMap<String, (String, String)> {
        self.feeds.get(feed_url).cloned().unwrap_or_default()
    }

    /// Every infohash any feed currently wants served.
    pub fn desired(&self) -> BTreeSet<String> {
        self.feeds
            .values()
            .flat_map(|items| items.values().map(|(ih, _)| ih.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rss_enclosures() {
        let xml = br#"<rss version="2.0"><channel><title>x</title>
        <item><title>First &amp; Best</title>
          <enclosure url="https://e.com/a.torrent" length="1" type="application/x-bittorrent"/></item>
        <item><title>Second</title>
          <enclosure url="https://e.com/b.torrent" type="application/x-bittorrent"/></item>
        </channel></rss>"#;
        assert_eq!(
            parse_feed(xml).unwrap(),
            vec![
                FeedItem {
                    title: "First & Best".into(),
                    torrent_url: "https://e.com/a.torrent".into()
                },
                FeedItem {
                    title: "Second".into(),
                    torrent_url: "https://e.com/b.torrent".into()
                },
            ]
        );
    }

    #[test]
    fn ignores_non_torrent_enclosures() {
        let xml = br#"<rss><channel>
        <item><title>Audio</title><enclosure url="https://e.com/a.mp3" type="audio/mpeg"/></item>
        <item><title>By extension</title><enclosure url="https://e.com/b.torrent"/></item>
        </channel></rss>"#;
        let items = parse_feed(xml).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "By extension");
    }

    #[test]
    fn parses_atom_entries() {
        let xml = br#"<feed xmlns="http://www.w3.org/2005/Atom">
          <entry><title>Atom One</title>
            <link rel="enclosure" href="https://e.com/x.torrent" type="application/x-bittorrent"/>
          </entry></feed>"#;
        let items = parse_feed(xml).unwrap();
        assert_eq!(
            items,
            vec![FeedItem {
                title: "Atom One".into(),
                torrent_url: "https://e.com/x.torrent".into()
            }]
        );
    }

    #[test]
    fn invalid_xml_errors() {
        assert!(parse_feed(b"<rss><channel><item>").is_err());
    }

    #[test]
    fn unknown_entities_are_tolerated() {
        // HTML entities that are not valid XML but are widely emitted should not
        // fail the whole feed: they are kept literally, and other items parse.
        let xml = br#"<rss><channel>
        <item><title>One&nbsp;Two &copy; 2026</title>
          <enclosure url="https://e/a.torrent" type="application/x-bittorrent"/></item>
        <item><title>Plain</title>
          <enclosure url="https://e/b.torrent" type="application/x-bittorrent"/></item>
        </channel></rss>"#;
        let items = parse_feed(xml).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "One&nbsp;Two &copy; 2026");
        assert_eq!(items[1].title, "Plain");
    }

    #[test]
    fn unknown_entity_in_enclosure_url_is_tolerated() {
        // The bogus entity is inside the value we actually read (`url`), so this
        // drives the tolerant attribute path. The valid `&amp;` in the same value
        // must still be decoded; only the unknown `&bogus;` stays literal.
        let xml = br#"<rss><channel>
        <item><title>Has bad attr</title>
          <enclosure url="https://e/a.torrent?q=1&amp;bogus;" type="application/x-bittorrent"/></item>
        </channel></rss>"#;
        let items = parse_feed(xml).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].torrent_url, "https://e/a.torrent?q=1&bogus;");
    }

    #[test]
    fn invalid_numeric_reference_is_tolerated() {
        // Out-of-range numeric references must not fail the whole feed.
        let xml = br#"<rss><channel>
        <item><title>Bad &#x110000; ref</title>
          <enclosure url="https://e/a.torrent" type="application/x-bittorrent"/></item>
        </channel></rss>"#;
        let items = parse_feed(xml).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Bad &#x110000; ref");
    }

    #[test]
    fn unescape_tolerant_decodes_known_keeps_unknown() {
        assert_eq!(unescape_tolerant("a&amp;b"), "a&b");
        assert_eq!(unescape_tolerant("x&#65;y"), "xAy");
        assert_eq!(unescape_tolerant("x&#x41;y"), "xAy");
        assert_eq!(unescape_tolerant("a&nbsp;b"), "a&nbsp;b");
        assert_eq!(unescape_tolerant("bare & ampersand"), "bare & ampersand");
    }

    #[test]
    fn resolves_relative_urls() {
        let feed = "https://e.com/data/feed.xml";
        assert_eq!(
            resolve_url(feed, "a.torrent"),
            "https://e.com/data/a.torrent"
        );
        assert_eq!(
            resolve_url(feed, "/abs/a.torrent"),
            "https://e.com/abs/a.torrent"
        );
        assert_eq!(
            resolve_url(feed, "https://x/y.torrent"),
            "https://x/y.torrent"
        );
    }

    #[test]
    fn feed_store_union_and_failure_preservation() {
        let mut store = FeedStore::new(&["a".into(), "b".into()]);
        let mut a = BTreeMap::new();
        a.insert("u1".into(), ("ih1".into(), "T1".into()));
        store.replace("a", a);
        // Feed b "fails" this cycle: we never call replace, so it stays empty,
        // while a's torrent remains desired.
        assert_eq!(store.desired(), BTreeSet::from(["ih1".to_string()]));

        // Now a drops its torrent; empty feed => caller would preserve, but if
        // it truly replaces, desired empties.
        store.replace("a", BTreeMap::new());
        assert!(store.desired().is_empty());
    }
}
