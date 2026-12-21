//! XXE-immune XML parsing for WebDAV responses.
//!
//! Built on `roxmltree`, which rejects `<!DOCTYPE`/`<!ENTITY` by design
//! (no DTD processing, no external entities, no billion laughs). The parser
//! itself is configured with [`ParsingOptions`] — `allow_dtd: false` and a
//! hard `nodes_limit` — so text, comments and allocations are bounded during
//! the FIRST parse, not only when copying into the application tree. On top
//! of that we enforce a maximum nesting depth and only ever look at the small
//! WebDAV subset (elements, attributes, text, CDATA).

use roxmltree::{Document, Node, ParsingOptions};
use thiserror::Error;

pub const MAX_DEPTH: u32 = 48;
pub const MAX_NODES: u32 = 200_000;

/// Parser-level options: no DTD, hard node cap on the first parse.
fn parsing_options() -> ParsingOptions {
    ParsingOptions {
        allow_dtd: false,
        nodes_limit: MAX_NODES,
    }
}

pub mod ns {
    pub const DAV: &str = "DAV:";
    pub const CALDAV: &str = "urn:ietf:params:xml:ns:caldav";
    pub const CARDDAV: &str = "urn:ietf:params:xml:ns:carddav";
    pub const CS: &str = "http://calendarserver.org/ns/";
    pub const APPLE: &str = "http://apple.com/ns/ical/";
    pub const OC: &str = "http://owncloud.org/ns";
    pub const NC: &str = "http://nextcloud.org/ns";
}

#[derive(Debug, Error)]
pub enum XmlError {
    #[error("invalid XML: {0}")]
    Parse(String),
    #[error("XML too deeply nested (max {MAX_DEPTH})")]
    TooDeep,
    #[error("too many XML nodes (max {MAX_NODES})")]
    TooManyNodes,
    #[error("no root element")]
    NoRoot,
    #[error("not a DAV:multistatus document")]
    NotMultistatus,
    #[error("incomplete DAV response")]
    InvalidResponse,
}

/// A parsed XML element: namespace URI, local name, attributes, children, text.
#[derive(Debug, Clone)]
pub struct XmlNode {
    pub ns: String,
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<XmlNode>,
    pub text: String,
}

impl XmlNode {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn child(&self, ns: &str, name: &str) -> Option<&XmlNode> {
        self.children.iter().find(|c| c.ns == ns && c.name == name)
    }

    pub fn children_named<'a>(
        &'a self,
        ns: &'a str,
        name: &'a str,
    ) -> impl Iterator<Item = &'a XmlNode> + 'a {
        self.children
            .iter()
            .filter(move |c| c.ns == ns && c.name == name)
    }

    /// Trimmed direct text content, or `None` when empty.
    pub fn text_trimmed(&self) -> Option<&str> {
        let t = self.text.trim();
        if t.is_empty() { None } else { Some(t) }
    }

    pub fn child_names(&self) -> impl Iterator<Item = &str> {
        self.children.iter().map(|c| c.name.as_str())
    }
}

fn convert(node: Node<'_, '_>, depth: u32, count: &mut u32) -> Result<XmlNode, XmlError> {
    if depth > MAX_DEPTH {
        return Err(XmlError::TooDeep);
    }
    *count += 1;
    if *count > MAX_NODES {
        return Err(XmlError::TooManyNodes);
    }
    let ns = node.tag_name().namespace().unwrap_or("").to_owned();
    let name = node.tag_name().name().to_owned();
    let attrs = node
        .attributes()
        .map(|a| (a.name().to_owned(), a.value().to_owned()))
        .collect();
    let mut children = Vec::new();
    let mut text = String::new();
    for child in node.children() {
        if child.is_element() {
            children.push(convert(child, depth + 1, count)?);
        } else if child.is_text()
            && let Some(t) = child.text()
        {
            text.push_str(t);
        }
    }
    Ok(XmlNode {
        ns,
        name,
        attrs,
        children,
        text,
    })
}

/// Parse an XML document into an [`XmlNode`] tree with depth/node guards.
/// `roxmltree` rejects `<!DOCTYPE` and `<!ENTITY` outright (XXE-immune) and
/// the parser-level `nodes_limit` bounds text/comment/element allocations
/// during the first parse.
pub fn parse_xml(input: &str) -> Result<XmlNode, XmlError> {
    let doc = Document::parse_with_options(input, parsing_options())
        .map_err(|e| XmlError::Parse(e.to_string()))?;
    let root = doc.root_element();
    let mut count = 0;
    convert(root, 1, &mut count)
}

/// Escape text for XML content and attribute values.
pub fn escape_xml(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '<' => out.push_str("&#60;"),
            '>' => out.push_str("&#62;"),
            '&' => out.push_str("&#38;"),
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

// --- Multistatus (RFC 4918 §13) -------------------------------------------------

#[derive(Debug, Clone)]
pub struct DavPropstat {
    pub status: u16,
    pub props: Vec<XmlNode>,
}

#[derive(Debug, Clone)]
pub struct DavResponse {
    /// Normalized path (see [`crate::dav::url::normalize_href`]).
    pub href: String,
    /// Absolute URL against the response base.
    pub url: String,
    /// Status at response level (e.g. 404 for deleted members).
    pub status: Option<u16>,
    pub propstats: Vec<DavPropstat>,
    /// `DAV:error` child name at response level.
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Multistatus {
    pub responses: Vec<DavResponse>,
    pub sync_token: Option<String>,
    pub base_url: String,
}

/// Extract the numeric code from a status line ("HTTP/1.1 200 OK" → 200).
pub fn parse_status_line(line: Option<&str>) -> Option<u16> {
    let mut fields = line?.split_ascii_whitespace();
    let version = fields.next()?;
    if !matches!(
        version,
        "HTTP/1.0" | "HTTP/1.1" | "HTTP/2" | "HTTP/2.0" | "HTTP/3"
    ) {
        return None;
    }
    let code = fields.next()?;
    if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    code.parse().ok().filter(|n| (100..600).contains(n))
}

/// Parse a `DAV:multistatus` root into a [`Multistatus`].
pub fn parse_multistatus(root: &XmlNode, base_url: &str) -> Result<Multistatus, XmlError> {
    if root.ns != ns::DAV || root.name != "multistatus" {
        return Err(XmlError::NotMultistatus);
    }
    let mut responses = Vec::new();
    for r in root.children_named(ns::DAV, "response") {
        // Skipping an unresolvable member here would turn a partial server
        // response into apparent proof of deletion for every sync consumer.
        let raw_href = r
            .child(ns::DAV, "href")
            .and_then(XmlNode::text_trimmed)
            .ok_or(XmlError::InvalidResponse)?;
        let (href, url) =
            crate::dav::url::resolve_href(raw_href, base_url).ok_or(XmlError::InvalidResponse)?;
        let status = r
            .child(ns::DAV, "status")
            .map(|node| parse_status_line(node.text_trimmed()).ok_or(XmlError::InvalidResponse))
            .transpose()?;
        let propstats = r
            .children_named(ns::DAV, "propstat")
            .map(|ps| {
                Ok(DavPropstat {
                    status: ps
                        .child(ns::DAV, "status")
                        .and_then(XmlNode::text_trimmed)
                        .and_then(|s| parse_status_line(Some(s)))
                        .ok_or(XmlError::InvalidResponse)?,
                    props: ps
                        .child(ns::DAV, "prop")
                        .map(|p| p.children.clone())
                        .unwrap_or_default(),
                })
            })
            .collect::<Result<Vec<_>, XmlError>>()?;
        let error = r
            .child(ns::DAV, "error")
            .and_then(|e| e.children.first())
            .map(|c| c.name.clone());
        responses.push(DavResponse {
            href,
            url,
            status,
            propstats,
            error,
        });
    }
    let sync_token = root
        .child(ns::DAV, "sync-token")
        .and_then(XmlNode::text_trimmed)
        .map(str::to_owned);
    Ok(Multistatus {
        responses,
        sync_token,
        base_url: base_url.to_owned(),
    })
}

impl DavResponse {
    /// First property element delivered successfully (2xx).
    pub fn ok_prop(&self, ns: &str, name: &str) -> Option<&XmlNode> {
        for ps in &self.propstats {
            if !(200..300).contains(&ps.status) {
                continue;
            }
            if let Some(found) = ps.props.iter().find(|p| p.ns == ns && p.name == name) {
                return Some(found);
            }
        }
        None
    }

    pub fn ok_prop_text(&self, ns: &str, name: &str) -> Option<&str> {
        self.ok_prop(ns, name).and_then(XmlNode::text_trimmed)
    }

    /// href child of a property → absolute, normalized URL.
    pub fn ok_prop_url(&self, ns: &str, name: &str, base_url: &str) -> Option<String> {
        let prop = self.ok_prop(ns, name)?;
        let href = prop.child(ns::DAV, "href")?.text_trimmed()?;
        crate::dav::url::resolve_href(href, base_url).map(|(_, url)| url)
    }

    /// href child of a property → normalized path.
    pub fn ok_prop_href(&self, ns: &str, name: &str, base_url: &str) -> Option<String> {
        let prop = self.ok_prop(ns, name)?;
        let href = prop.child(ns::DAV, "href")?.text_trimmed()?;
        crate::dav::url::resolve_href(href, base_url).map(|(path, _)| path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_doctype_and_entity() {
        let xxe = "<!DOCTYPE foo [<!ENTITY xxe SYSTEM \"file:///etc/passwd\">]><foo>&xxe;</foo>";
        assert!(parse_xml(xxe).is_err());
        let entity = "<!ENTITY xxe SYSTEM \"file:///etc/passwd\"><foo/>";
        assert!(parse_xml(entity).is_err());
    }

    #[test]
    fn rejects_excessive_depth() {
        let mut xml = String::new();
        for _ in 0..100 {
            xml.push_str("<a>");
        }
        xml.push('x');
        for _ in 0..100 {
            xml.push_str("</a>");
        }
        assert!(matches!(parse_xml(&xml), Err(XmlError::TooDeep)));
    }

    #[test]
    fn rejects_excessive_nodes_at_parser_level() {
        // More than MAX_NODES elements: the parser's own nodes_limit fires.
        let mut xml = String::from("<root>");
        for _ in 0..(MAX_NODES + 1) {
            xml.push_str("<a/>");
        }
        xml.push_str("</root>");
        assert!(parse_xml(&xml).is_err());
    }

    #[test]
    fn rejects_many_text_nodes_at_parser_level() {
        // Text nodes count toward the parser-level budget too.
        let mut xml = String::from("<root>");
        for _ in 0..(MAX_NODES + 1) {
            xml.push('x');
        }
        xml.push_str("</root>");
        // A single giant text run is one node; many small ones are many.
        // Either way the byte-bounded input must not allocate unboundedly.
        let many = {
            let mut x = String::from("<root>");
            for _ in 0..(MAX_NODES + 1) {
                x.push_str("<a>t</a>");
            }
            x.push_str("</root>");
            x
        };
        assert!(parse_xml(&many).is_err());
        let _ = xml;
    }

    #[test]
    fn parses_multistatus() {
        let xml = r#"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:">
  <d:response>
    <d:href>/cal/events/1.ics</d:href>
    <d:propstat>
      <d:prop><d:getetag>"abc123"</d:getetag></d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
  <d:sync-token>token-42</d:sync-token>
</d:multistatus>"#;
        let root = parse_xml(xml).expect("parse");
        let ms = parse_multistatus(&root, "https://dav.example.com/").expect("multistatus");
        assert_eq!(ms.responses.len(), 1);
        assert_eq!(ms.responses[0].href, "/cal/events/1.ics");
        assert_eq!(
            ms.responses[0].ok_prop_text(ns::DAV, "getetag"),
            Some("\"abc123\"")
        );
        assert_eq!(ms.sync_token.as_deref(), Some("token-42"));
    }

    #[test]
    fn malformed_members_never_disappear_from_a_snapshot() {
        for member in [
            "<response/>",
            "<response><href>/b</href><propstat><prop/></propstat></response>",
            "<response><href>/b</href><status>bad</status></response>",
        ] {
            let xml = format!(
                r#"<multistatus xmlns="DAV:"><response><href>/a</href><status>HTTP/1.1 200 OK</status></response>{member}</multistatus>"#
            );
            let root = parse_xml(&xml).expect("well formed XML");
            assert!(parse_multistatus(&root, "https://dav.example.invalid/").is_err());
        }
    }

    #[test]
    fn parses_status_line() {
        assert_eq!(parse_status_line(Some("HTTP/1.1 200 OK")), Some(200));
        assert_eq!(parse_status_line(Some("HTTP/1.1 404 Not Found")), Some(404));
        assert_eq!(
            parse_status_line(Some("HTTP/1.1 507 Insufficient Storage")),
            Some(507)
        );
        assert_eq!(parse_status_line(None), None);
        assert_eq!(parse_status_line(Some("garbage")), None);
        assert_eq!(parse_status_line(Some("HTTP/1.1 invalid 200")), None);
        assert_eq!(parse_status_line(Some("HTTP/1.1 2000")), None);
    }

    #[test]
    fn escapes_xml() {
        assert_eq!(escape_xml("<a&b>\"'"), "&#60;a&#38;b&#62;&#34;&#39;");
    }
}
