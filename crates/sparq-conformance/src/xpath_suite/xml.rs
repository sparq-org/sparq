//! The elements of an XML file, as much as the test catalogue needs.

use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

#[derive(Default)]
pub(super) struct Element {
    /// The name without its prefix.
    pub name: String,
    pub attributes: Vec<(String, String)>,
    /// The text in front of the first child.
    pub text: String,
    pub children: Vec<Element>,
}

impl Element {
    pub(super) fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    pub(super) fn named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> {
        self.children.iter().filter(move |c| c.name == name)
    }

    fn push_text(&mut self, text: &str) {
        if self.children.is_empty() {
            self.text.push_str(text);
        }
    }
}

/// The root element of `xml`.
pub(super) fn parse(xml: &str) -> Result<Element, String> {
    let mut reader = Reader::from_str(xml);
    let mut open = vec![Element::default()];
    loop {
        let event = reader.read_event().map_err(|e| e.to_string())?;
        let Some(current) = open.last_mut() else {
            return Err("an end without a start".into());
        };
        match event {
            Event::Start(e) => open.push(element(&e)?),
            Event::Empty(e) => current.children.push(element(&e)?),
            Event::End(_) => {
                let done = open.pop().ok_or("an end without a start")?;
                open.last_mut().ok_or("an end without a start")?.children.push(done);
            }
            Event::Text(t) => {
                current.push_text(&t.decode().map_err(|e| e.to_string())?.replace("\r\n", "\n"));
            }
            Event::CData(t) => {
                current.push_text(&t.decode().map_err(|e| e.to_string())?.replace("\r\n", "\n"));
            }
            Event::GeneralRef(r) => {
                if let Some(c) = r.resolve_char_ref().map_err(|e| e.to_string())? {
                    current.push_text(c.encode_utf8(&mut [0; 4]));
                } else {
                    let name = r.decode().map_err(|e| e.to_string())?;
                    let text = resolve_predefined_entity(&name);
                    current.push_text(text.ok_or_else(|| format!("the entity {name}"))?);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let mut document = open.pop().filter(|_| open.is_empty()).ok_or("an open element")?;
    document.children.pop().ok_or_else(|| "no element".into())
}

fn element(start: &BytesStart<'_>) -> Result<Element, String> {
    let name = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let mut out = Element { name: name(start.local_name().as_ref()), ..Element::default() };
    for attribute in start.attributes() {
        let attribute = attribute.map_err(|e| e.to_string())?;
        let value = String::from_utf8_lossy(&attribute.value).into_owned();
        let value = quick_xml::escape::unescape(&value).map_err(|e| e.to_string())?;
        out.attributes.push((name(attribute.key.as_ref()), value.into_owned()));
    }
    Ok(out)
}
