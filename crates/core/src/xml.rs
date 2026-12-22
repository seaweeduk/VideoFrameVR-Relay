//! A small walk over an XML document for the feed and import readers: elements by local name
//! (no namespaces), attributes and text with entities resolved.

use quick_xml::XmlVersion;
use quick_xml::events::Event;
use quick_xml::reader::Reader;

pub(crate) enum Node<'a> {
    Open {
        name: &'a str,
        attrs: &'a [(String, String)],
    },
    Text(&'a str),
    Close {
        name: &'a str,
    },
}

/// Calls `visit` for each element start, end and run of text. An empty element gives an
/// `Open` and a `Close`.
pub(crate) fn walk(xml: &str, mut visit: impl FnMut(Node<'_>)) -> Result<(), String> {
    let mut reader = Reader::from_str(xml.trim_start_matches('\u{feff}'));
    let mut text = String::new();
    let mut attrs: Vec<(String, String)> = Vec::new();
    loop {
        let event = reader
            .read_event()
            .map_err(|e| format!("at byte {}: {e}", reader.buffer_position()))?;
        match &event {
            Event::Text(t) => {
                text.push_str(&t.xml10_content());
                continue;
            }
            Event::CData(t) => {
                text.push_str(&t.xml10_content());
                continue;
            }
            Event::GeneralRef(r) => {
                match r.resolve_char_ref() {
                    Ok(Some(c)) => text.push(c),
                    _ => text.push_str(match &**r {
                        "amp" => "&",
                        "lt" => "<",
                        "gt" => ">",
                        "quot" => "\"",
                        "apos" => "'",
                        _ => "",
                    }),
                }
                continue;
            }
            _ => {}
        }
        if !text.trim().is_empty() {
            visit(Node::Text(text.trim()));
        }
        text.clear();
        match event {
            Event::Start(ref e) | Event::Empty(ref e) => {
                attrs.clear();
                for attr in e.attributes().with_checks(false).flatten() {
                    let value = attr
                        .normalized_value(XmlVersion::Implicit1_0)
                        .map(|v| v.into_owned())
                        .unwrap_or_else(|_| attr.value.clone().into_owned());
                    attrs.push((attr.key.local_name().as_ref().to_owned(), value));
                }
                let name = e.local_name();
                visit(Node::Open {
                    name: name.as_ref(),
                    attrs: &attrs,
                });
                if matches!(event, Event::Empty(_)) {
                    visit(Node::Close {
                        name: name.as_ref(),
                    });
                }
            }
            Event::End(ref e) => visit(Node::Close {
                name: e.local_name().as_ref(),
            }),
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

pub(crate) fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}
