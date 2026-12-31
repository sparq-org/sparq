//! `geo:gmlLiteral` lexical forms <-> CRS-tagged geometries. sq-zy0
//!
//! GeoSPARQL (1.0 §8.5.2 / 1.1 §8.8) defines a second geometry serialization
//! datatype, `geo:gmlLiteral`, whose lexical form is a **GML geometry element**
//! (an XML fragment) in the OGC *GML Simple Features* profile. GeoSPARQL only
//! ever uses the geometry subset of GML (points, curves, surfaces and their
//! aggregates), so this module is a focused GML-SF *geometry* parser — NOT a
//! general GML processor.
//!
//! ```text
//! "<gml:Point srsName=\"http://www.opengis.net/def/crs/OGC/1.3/CRS84\">\
//!    <gml:pos>-83.4 34.3</gml:pos></gml:Point>"^^geo:gmlLiteral
//! ```
//!
//! Output is the SAME [`GeoGeometry`] the WKT path produces
//! (a [`geo_types::Geometry<f64>`] tagged with a [`Crs`]), so every
//! downstream `geof:` function, the [`GeoIndex`](crate::GeoIndex), and the CRS /
//! axis-order handling work UNCHANGED. As with WKT, coordinates are normalised
//! to x = longitude / y = latitude: an EPSG:4326 `srsName` (LAT/LONG axis order)
//! is axis-swapped on parse exactly as the WKT path swaps EPSG:4326 literals.
//!
//! ## Supported GML-SF geometry elements
//!
//! * `gml:Point` — coordinates via `gml:pos` (GML 3) or `gml:coordinates`
//!   (GML 2 legacy, still emitted by many tools);
//! * `gml:LineString` — `gml:posList`, repeated `gml:pos`, or `gml:coordinates`;
//! * `gml:Polygon` — one `gml:exterior` ring and zero or more `gml:interior`
//!   rings, each a `gml:LinearRing` (GML 3) or the GML 2
//!   `gml:outerBoundaryIs` / `gml:innerBoundaryIs` spellings;
//! * `gml:MultiPoint` — `gml:pointMember` / `gml:pointMembers`;
//! * `gml:MultiCurve` — `gml:curveMember(s)` of `gml:LineString` (the SF
//!   curve type) -> a [`geo_types::MultiLineString`];
//! * `gml:MultiSurface` — `gml:surfaceMember(s)` of `gml:Polygon` -> a
//!   [`geo_types::MultiPolygon`];
//! * the GML 2 aggregates `gml:MultiLineString` (`gml:lineStringMember`) and
//!   `gml:MultiPolygon` (`gml:polygonMember`), accepted as synonyms.
//!
//! Namespace prefixes are NOT assumed to be `gml:`: elements are matched on
//! their LOCAL name (the part after the last `:`), so a document binding the GML
//! namespace to a different prefix — or to the default namespace — parses too.
//! `srsName` is read from the OUTERMOST geometry element (GML allows it on inner
//! elements; the SF profile keeps it on the root, which is what we honour).
//!
//! ## Beyond GML-SF — real GML that is NOT in the gmlLiteral profile sq-47vu
//!
//! The GeoSPARQL `geo:gmlLiteral` profile is GML Simple-Features, but data in the
//! wild carries a few non-SF forms. These parse ADDITIVELY on the SAME path (they
//! never change how an SF literal parses) and are projected into the crate's
//! existing 2-D [`geo_types`] model:
//!
//! * `gml:Envelope` — `gml:lowerCorner` / `gml:upperCorner` -> the 5-point bbox
//!   rectangle [`Polygon`] (`minx miny -> maxx miny -> maxx maxy -> minx maxy ->
//!   minx miny`), so a bounding box can flow into the same topology machinery.
//! * `gml:Curve` / `gml:Surface` with arc segments — a `gml:Curve` is a sequence
//!   of `gml:segments`; we handle `gml:LineStringSegment` (linear),
//!   `gml:Arc` / `gml:ArcString` (a poly-arc through point triples) and
//!   `gml:CircularArcByCenterPoint` (centre + radius + start/end angle). Arc
//!   segments are **densified** to a polyline at a fixed angular step of
//!   [`ARC_STEP_DEG`] degrees per chord; the result is an APPROXIMATION (each arc
//!   is replaced by line segments), so downstream topology/area are approximate to
//!   that resolution. A `gml:Surface` is `gml:patches` of `gml:PolygonPatch`,
//!   whose rings may themselves contain arc segments and are densified the same way.
//! * `gml:srsDimension="3"` — 3-D coordinates parse as XYZ; the crate's geometry
//!   model is 2-D ([`geo_types::Coord<f64>`] has no Z), so **Z is parsed then
//!   projected out** (dropped). XY-only literals are unaffected.
//!
//! Deferred still (clean `GeoError::Unsupported`, tracked as beads):
//! `gml:Triangle` / `gml:PolygonPatch` tessellated `gml:TriangulatedSurface` /
//! `gml:TIN`, and elliptic / non-circular-arc interpolations.

use crate::literal::{swap_xy, Crs, GeoGeometry};
use crate::GeoError;
use geo_types::{
    Coord, Geometry, GeometryCollection, LineString, MultiLineString, MultiPoint, MultiPolygon,
    Point, Polygon,
};
use quick_xml::events::Event;
use quick_xml::reader::Reader;
use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write;
use std::rc::Rc;

// quick-xml 0.40 removed `BytesText::unescape()` and deprecated
// `Attribute::unescape_value()`. Both used to decode + resolve the XML
// predefined entities without attribute-value whitespace folding. We replicate
// that exact behaviour with `quick_xml::escape::unescape`
// (= `unescape_with(resolve_predefined_entity)`, the resolver the old methods
// used), rather than 0.40's `normalized_value`/`xml_content` which would add
// AVN whitespace folding / EOL normalization the old GML path never applied.
fn unescape_attr_value(raw: &[u8]) -> Result<Cow<'_, str>, GeoError> {
    if raw.contains(&b'<') {
        return Err(GeoError::Parse(
            "GML: literal '<' in attribute value".to_string(),
        ));
    }
    let s =
        std::str::from_utf8(raw).map_err(|e| GeoError::Parse(format!("GML attr error: {e}")))?;
    quick_xml::escape::unescape(s).map_err(|e| GeoError::Parse(format!("GML attr error: {e}")))
}

/// Parses a `geo:gmlLiteral` LEXICAL FORM (the literal's string value, without
/// the `^^geo:gmlLiteral` datatype): a GML-SF geometry element.
///
/// The CRS comes from the root element's `srsName` attribute (GeoSPARQL Req 11);
/// absent, it defaults to CRS84 — the same default the WKT path uses.
///
/// An EMPTY lexical form (an empty or whitespace-only string) is the EMPTY
/// geometry (GeoSPARQL Req 16 — the GML counterpart of the empty `wktLiteral`),
/// returned as an empty `GEOMETRYCOLLECTION` in CRS84 exactly as the WKT path
/// represents emptiness. A well-formed GML aggregate element that carries NO
/// members (e.g. `<gml:MultiPoint/>`, `<gml:MultiGeometry/>`) is likewise empty.
/// A `Point` or `LineString` containing only a blank `posList` without a
/// `count` attribute is also empty when its prolog has no unprocessed DTD
/// declarations. MultiPoint and MultiCurve omit empty members.
/// An `srsDimension` declaration applies to its element and descendants.
pub fn parse_gml_literal(lex: &str) -> Result<GeoGeometry, GeoError> {
    parse_gml(lex, false)
}

/// Like [`parse_gml_literal`], but refuse ambiguous coordinate sources, mixed
/// CRSs and open linear rings. Check or reproject the returned CRS before drawing.
pub fn parse_gml_for_drawing(lex: &str) -> Result<GeoGeometry, GeoError> {
    parse_gml(lex, true)
}

fn parse_gml(lex: &str, drawing: bool) -> Result<GeoGeometry, GeoError> {
    // R16: an empty/whitespace-only lexical form is the empty geometry.
    if lex.trim().is_empty() {
        return Ok(GeoGeometry::empty());
    }
    let node = parse_root(lex, drawing)?;
    let crs = Crs::clone(&node.crs);
    let geometry = build_geometry(&node)?;
    // EPSG:4326 is LAT/LONG; normalise to internal long/lat exactly as WKT does.
    let geometry = if crs == Crs::Epsg4326 { swap_xy(geometry) } else { geometry };
    GeoGeometry { crs, geometry }.checked()
}

// ---- GeoGeometry -> GML 3 Simple Features ---------------------------------

/// Serialises a CRS-tagged geometry to the GML 3 Simple Features profile.
/// sq-i3wb5
pub(crate) fn serialize_gml_literal(value: &GeoGeometry) -> String {
    // Internal geographic coordinates are always longitude/latitude. GML uses
    // the declared CRS axis order, so reverse the parser's EPSG:4326 swap.
    let geometry = if value.crs == Crs::Epsg4326 {
        swap_xy(value.geometry.clone())
    } else {
        value.geometry.clone()
    };

    let mut output = String::new();
    write_geometry(&mut output, &geometry, Some(&value.crs));
    output
}

fn write_geometry(output: &mut String, geometry: &Geometry<f64>, root_crs: Option<&Crs>) {
    match geometry {
        Geometry::Point(point) => write_point(output, point, root_crs),
        Geometry::Line(line) => {
            write_linestring(output, &[line.start, line.end], root_crs);
        }
        Geometry::LineString(line) => write_linestring(output, &line.0, root_crs),
        Geometry::Polygon(polygon) => write_polygon(output, polygon, root_crs),
        Geometry::MultiPoint(points) => {
            write_start(output, "MultiPoint", root_crs);
            for point in points {
                output.push_str("<gml:pointMember>");
                write_point(output, point, None);
                output.push_str("</gml:pointMember>");
            }
            output.push_str("</gml:MultiPoint>");
        }
        Geometry::MultiLineString(lines) => {
            write_start(output, "MultiCurve", root_crs);
            for line in lines {
                output.push_str("<gml:curveMember>");
                write_linestring(output, &line.0, None);
                output.push_str("</gml:curveMember>");
            }
            output.push_str("</gml:MultiCurve>");
        }
        Geometry::MultiPolygon(polygons) => {
            write_start(output, "MultiSurface", root_crs);
            for polygon in polygons {
                output.push_str("<gml:surfaceMember>");
                write_polygon(output, polygon, None);
                output.push_str("</gml:surfaceMember>");
            }
            output.push_str("</gml:MultiSurface>");
        }
        Geometry::GeometryCollection(collection) => {
            write_start(output, "MultiGeometry", root_crs);
            for child in collection {
                output.push_str("<gml:geometryMember>");
                write_geometry(output, child, None);
                output.push_str("</gml:geometryMember>");
            }
            output.push_str("</gml:MultiGeometry>");
        }
        Geometry::Rect(rect) => write_polygon(output, &rect.to_polygon(), root_crs),
        Geometry::Triangle(triangle) => {
            write_polygon(output, &triangle.to_polygon(), root_crs);
        }
    }
}

fn write_start(output: &mut String, name: &str, root_crs: Option<&Crs>) {
    write!(output, "<gml:{name}").expect("writing to a String cannot fail");
    if let Some(crs) = root_crs {
        output.push_str(" xmlns:gml=\"http://www.opengis.net/gml/3.2\" srsName=\"");
        output.push_str(&quick_xml::escape::escape(crs.iri()));
        output.push('"');
    }
    output.push('>');
}

fn write_point(output: &mut String, point: &Point<f64>, root_crs: Option<&Crs>) {
    write_start(output, "Point", root_crs);
    output.push_str("<gml:pos>");
    write_coord(output, point.0);
    output.push_str("</gml:pos></gml:Point>");
}

fn write_linestring(output: &mut String, coords: &[Coord<f64>], root_crs: Option<&Crs>) {
    write_start(output, "LineString", root_crs);
    output.push_str("<gml:posList>");
    write_coords(output, coords);
    output.push_str("</gml:posList></gml:LineString>");
}

fn write_polygon(output: &mut String, polygon: &Polygon<f64>, root_crs: Option<&Crs>) {
    write_start(output, "Polygon", root_crs);
    output.push_str("<gml:exterior>");
    write_ring(output, polygon.exterior());
    output.push_str("</gml:exterior>");
    for ring in polygon.interiors() {
        output.push_str("<gml:interior>");
        write_ring(output, ring);
        output.push_str("</gml:interior>");
    }
    output.push_str("</gml:Polygon>");
}

fn write_ring(output: &mut String, ring: &LineString<f64>) {
    output.push_str("<gml:LinearRing><gml:posList>");
    write_coords(output, &ring.0);
    output.push_str("</gml:posList></gml:LinearRing>");
}

fn write_coords(output: &mut String, coords: &[Coord<f64>]) {
    for (index, coord) in coords.iter().enumerate() {
        if index != 0 {
            output.push(' ');
        }
        write_coord(output, *coord);
    }
}

fn write_coord(output: &mut String, coord: Coord<f64>) {
    write!(output, "{} {}", coord.x, coord.y).expect("writing to a String cannot fail");
}

// ---- Stage 1: XML -> a small geometry DOM ----------------------------------

/// The deepest element nesting accepted. The geometry builders recurse per level.
const MAX_ELEMENT_DEPTH: usize = 128;

/// A parsed GML element: its local name, its `srsName`-derived CRS, the
/// coordinate dimension in force, the whitespace-collapsed text it directly
/// contained, and its child elements.
#[derive(Debug)]
struct Node {
    /// Drawing requires unambiguous positions even where ingestion is permissive.
    drawing: bool,
    /// Local name (namespace prefix stripped), lower-cased for matching.
    name: String,
    /// CRS resolved from the nearest `srsName` (root element's, in practice).
    crs: Rc<Crs>,
    /// Coordinate dimension from the nearest `srsDimension` (`2` if none seen),
    /// inherited downward like `crs`. `3` means XYZ — Z is dropped on parse
    /// (the geometry model is 2-D). sq-47vu
    dim: usize,
    /// Concatenated character data directly inside this element.
    text: String,
    /// Non-whitespace CDATA or references that the coordinate reader does not parse.
    has_unparsed_text: bool,
    /// An entity whose replacement text is unavailable to the geometry builder.
    has_unresolved_entity: bool,
    /// An attribute value could not be validated, or the DTD may supply attributes.
    has_unchecked_attributes: bool,
    /// A malformed count is zero. Either way its presence rules out an empty list.
    position_count: Option<usize>,
    children: Vec<Node>,
}

impl Node {
    /// For drawing, refuse an element with several children where only one is read.
    fn drawn_whole(&self) -> Result<(), GeoError> {
        if self.drawing && self.children.len() > 1 {
            return Err(GeoError::Unsupported(format!(
                "GML <{}> with more than one part",
                self.name
            )));
        }
        Ok(())
    }

    /// The only child named `name`. For drawing, refuse a second one.
    fn sole_child<'a>(&'a self, name: &'a str) -> Result<Option<&'a Node>, GeoError> {
        let mut found = self.children_named(name);
        let first = found.next();
        if self.drawing && found.next().is_some() {
            return Err(GeoError::Parse(format!("Multiple GML <{name}> in <{}>", self.name)));
        }
        Ok(first)
    }

    /// The first child whose local name equals `name` (case-insensitive).
    fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }
    /// All children whose local name equals `name`.
    fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> {
        self.children.iter().filter(move |c| c.name == name)
    }

    fn resolved_text(&self) -> Result<&str, GeoError> {
        if self.has_unresolved_entity {
            return Err(GeoError::Parse(format!(
                "GML <{}>: unresolved entity",
                self.name
            )));
        }
        Ok(&self.text)
    }

    fn has_character_data(&self) -> bool {
        !self.text.is_empty() || self.has_unparsed_text
    }

    fn member_children(&self, expected: Option<&str>) -> Result<&[Node], GeoError> {
        if self.has_character_data() {
            return Err(GeoError::Parse(format!(
                "GML <{}>: member wrapper must contain only geometry elements",
                self.name
            )));
        }
        if self.name.ends_with("member") && self.children.len() != 1 {
            return Err(GeoError::Parse(format!(
                "GML <{}>: expected exactly one geometry child",
                self.name
            )));
        }
        match expected {
            Some(expected) if self.children.iter().any(|child| child.name != expected) => {
                Err(GeoError::Unsupported(format!(
                    "GML <{}>: expected <{expected}> child",
                    self.name
                )))
            }
            _ => Ok(&self.children),
        }
    }
}

/// Local name (after the last `:`), lower-cased.
fn local_name(qname: &[u8]) -> String {
    let s = String::from_utf8_lossy(qname);
    let local = s.rsplit(':').next().unwrap_or(&s);
    local.to_ascii_lowercase()
}

/// Resolves a `srsName` attribute value to a [`Crs`]. EPSG codes appear in many
/// equivalent IRI/URN spellings; the common ones are normalised so axis-order
/// handling matches the WKT path.
fn crs_from_srs_name(srs: &str) -> Crs {
    let s = srs.trim();
    // urn:ogc:def:crs:EPSG::4326 / EPSG:4326 / .../EPSG/0/4326 all mean 4326.
    let is_4326 = s.ends_with(":4326")
        || s.ends_with("/4326")
        || s == crate::vocab::EPSG_4326;
    let is_crs84 = s == crate::vocab::CRS84
        || s.ends_with("CRS84")
        || s.ends_with(":CRS84");
    if is_crs84 {
        Crs::Crs84
    } else if is_4326 {
        Crs::Epsg4326
    } else {
        Crs::from_iri(s)
    }
}

// A suffix alone cannot identify a coordinate system on a map.
fn drawing_crs(name: &str) -> Crs {
    match name {
        "CRS84" | "OGC:CRS84" | "urn:ogc:def:crs:OGC::CRS84" | "urn:ogc:def:crs:OGC:1.3:CRS84" => {
            Crs::Crs84
        }
        // The legacy URL uses x/y, unlike the latitude-first EPSG URN.
        "http://www.opengis.net/gml/srs/epsg.xml#4326" => Crs::Crs84,
        _ => match name
            .strip_prefix("EPSG:")
            .or_else(|| name.strip_prefix("http://www.opengis.net/gml/srs/epsg.xml#"))
            .or_else(|| {
                let rest = name.strip_prefix("urn:ogc:def:crs:EPSG:")?;
                rest.split_once(':').map(|(_, code)| code)
            })
        {
            Some(code) => Crs::from_iri(&format!("http://www.opengis.net/def/crs/EPSG/0/{code}")),
            None => Crs::from_iri(name),
        },
    }
}

/// Reads a start/empty element, inheriting CRS and coordinate dimension from its
/// parent. `srsName` and `srsDimension` are matched on their local names. sq-47vu
fn read_element(
    e: &quick_xml::events::BytesStart<'_>,
    parent: Option<&Node>,
    drawing: bool,
) -> Result<Node, GeoError> {
    let mut crs = parent.map_or_else(|| Rc::new(Crs::Crs84), |node| Rc::clone(&node.crs));
    let mut dim = parent.map_or(2, |node| node.dim);
    let mut has_unchecked_attributes = parent.is_some_and(|node| node.has_unchecked_attributes);
    let mut position_count = None;
    let mut declared_crs = false;
    let element = local_name(e.name().as_ref());
    for attr in e.attributes() {
        let attr = attr.map_err(|err| GeoError::Parse(format!("GML attr error: {err}")))?;
        let name = attr
            .key
            .as_namespace_binding()
            .is_none()
            .then(|| local_name(attr.key.as_ref()));
        match name.as_deref() {
            Some(key @ ("cs" | "ts" | "decimal")) if drawing && element == "coordinates" => {
                let default = match key {
                    "cs" => ",",
                    "ts" => " ",
                    _ => ".",
                };
                if unescape_attr_value(&attr.value)? != default {
                    return Err(GeoError::Parse(format!("Unsupported GML coordinates {key}")));
                }
            }
            Some("srsname") if drawing => {
                let name = unescape_attr_value(&attr.value)?;
                let declared = drawing_crs(name.trim());
                if (parent.is_some() || declared_crs) && *crs != declared {
                    return Err(GeoError::Parse(format!("Conflicting GML CRS <{name}>")));
                }
                crs = Rc::new(declared);
                declared_crs = true;
            }
            Some("srsname") => {
                crs = Rc::new(crs_from_srs_name(&unescape_attr_value(&attr.value)?));
            }
            Some("srsdimension") => {
                let val = unescape_attr_value(&attr.value)?;
                if let Some(d) = val.trim().parse::<usize>().ok().filter(|d| *d >= 2) {
                    dim = d;
                } else if drawing {
                    return Err(GeoError::Parse(format!("Invalid GML srsDimension {val}")));
                }
            }
            name => {
                let value = unescape_attr_value(&attr.value);
                if name == Some("count") {
                    let count = value.as_deref().unwrap_or("").trim().parse().unwrap_or(0);
                    position_count = Some(count);
                }
                // Metadata may use entities that the coordinate reader does not resolve.
                has_unchecked_attributes |= value.is_err();
            }
        }
    }
    Ok(Node {
        drawing,
        name: element,
        crs,
        dim,
        text: String::new(),
        has_unparsed_text: false,
        has_unresolved_entity: false,
        has_unchecked_attributes,
        position_count,
        children: Vec::new(),
    })
}

fn is_xml_whitespace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

// XML 1.0 NameStartChar and NameChar (productions 4 and 4a).
fn is_xml_name(name: &str) -> bool {
    fn name_start(c: char) -> bool {
        matches!(c,
            ':' | 'A'..='Z' | '_' | 'a'..='z'
            | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{2FF}'
            | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}' | '\u{200C}'..='\u{200D}'
            | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}'
            | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}' | '\u{10000}'..='\u{EFFFF}')
    }
    let mut chars = name.chars();
    chars.next().is_some_and(name_start)
        && chars.all(|c| {
            name_start(c)
                || matches!(c, '-' | '.' | '0'..='9' | '\u{B7}' | '\u{300}'..='\u{36F}' | '\u{203F}'..='\u{2040}')
        })
}

fn is_xml_char(c: char) -> bool {
    is_xml_whitespace(c)
        || matches!(c, ' '..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
}

fn quoted_xml_value(input: &str) -> Option<(&str, &str)> {
    let quote = input.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    input.strip_prefix(quote)?.split_once(quote)
}

/// Consumes `S name Eq` and a quoted value from an XML declaration.
fn declaration_value<'a>(input: &mut &'a str, name: &str) -> Option<&'a str> {
    let trimmed = input.trim_start_matches(is_xml_whitespace);
    if trimmed.len() == input.len() {
        return None;
    }
    let quoted = trimmed
        .strip_prefix(name)?
        .trim_start_matches(is_xml_whitespace)
        .strip_prefix('=')?
        .trim_start_matches(is_xml_whitespace);
    let (value, rest) = quoted_xml_value(quoted)?;
    *input = rest;
    Some(value)
}

/// Recognizes internal general entity declarations with literal values. The
/// first declaration determines whether a reference contributes only whitespace.
fn internal_entities(subset: &str) -> Option<HashMap<&str, bool>> {
    let mut entities = HashMap::new();
    let mut rest = subset.trim_start_matches(is_xml_whitespace);
    while !rest.is_empty() {
        rest = rest.strip_prefix("<!ENTITY")?;
        if !rest.starts_with(is_xml_whitespace) {
            return None;
        }
        let (name, value) = rest
            .trim_start_matches(is_xml_whitespace)
            .split_once(is_xml_whitespace)?;
        if !is_xml_name(name) || quick_xml::escape::resolve_xml_entity(name).is_some() {
            return None;
        }
        let (value, after) = quoted_xml_value(value.trim_start_matches(is_xml_whitespace))?;
        if value.contains('%') {
            return None;
        }
        let value = quick_xml::escape::unescape(value).ok()?;
        if !value.chars().all(is_xml_char) {
            return None;
        }
        entities
            .entry(name)
            .or_insert_with(|| value.chars().all(is_xml_whitespace));
        rest = after
            .trim_start_matches(is_xml_whitespace)
            .strip_prefix('>')?
            .trim_start_matches(is_xml_whitespace);
    }
    Some(entities)
}

/// A bare doctype or a subset of literal entity declarations can be fully
/// accounted for when checking a blank list for effective attributes.
fn read_doctype(markup: &str) -> Result<Option<HashMap<&str, bool>>, GeoError> {
    let body = markup
        .strip_prefix("<!DOCTYPE")
        .filter(|body| body.starts_with(is_xml_whitespace))
        .and_then(|body| body.strip_suffix('>'))
        .ok_or_else(|| GeoError::Parse("GML: malformed doctype".to_string()))?
        .trim_matches(is_xml_whitespace);
    let end = body
        .find(|c| is_xml_whitespace(c) || c == '[')
        .unwrap_or(body.len());
    let (name, declarations) = body.split_at(end);
    if !is_xml_name(name) {
        return Err(GeoError::Parse("GML: malformed doctype name".to_string()));
    }
    let declarations = declarations.trim_start_matches(is_xml_whitespace);
    if declarations.is_empty() {
        return Ok(Some(HashMap::new()));
    }
    Ok(declarations
        .strip_prefix('[')
        .and_then(|subset| subset.strip_suffix(']'))
        .and_then(internal_entities))
}

/// XMLDecl requires VersionInfo, followed by optional EncodingDecl and SDDecl.
fn validate_xml_declaration(decl: &quick_xml::events::BytesDecl<'_>) -> Option<()> {
    let mut input = std::str::from_utf8(decl).ok()?.strip_prefix("xml")?;
    let version = declaration_value(&mut input, "version")?.strip_prefix("1.")?;
    if version.is_empty() || !version.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if let Some(encoding) = declaration_value(&mut input, "encoding") {
        let (first, rest) = encoding.as_bytes().split_first()?;
        if !first.is_ascii_alphabetic()
            || !rest
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return None;
        }
    }
    if !matches!(
        declaration_value(&mut input, "standalone"),
        None | Some("yes" | "no")
    ) {
        return None;
    }
    input
        .trim_matches(is_xml_whitespace)
        .is_empty()
        .then_some(())
}

/// Reads the whole lexical form into a single root [`Node`] tree, propagating
/// the root `srsName` / `srsDimension` down to children (so inner geometry
/// builders see the CRS and coordinate dimension).
fn parse_root(lex: &str, drawing: bool) -> Result<Node, GeoError> {
    let mut reader = Reader::from_str(lex);
    // Reader positions exclude the leading UTF-8 BOM.
    let lex = lex.strip_prefix('\u{FEFF}').unwrap_or(lex);
    reader.config_mut().expand_empty_elements = true;
    reader.config_mut().check_comments = true;
    let mut stack: Vec<Node> = Vec::new();
    let mut root: Option<Node> = None;
    let mut doctype_entities = Some(HashMap::new());
    let mut seen_doctype = false;

    loop {
        let event_start = reader.buffer_position() as usize;
        match reader.read_event() {
            Err(e) => return Err(GeoError::Parse(format!("GML XML error: {e}"))),
            Ok(Event::Eof) => break,
            Ok(Event::Decl(_)) if event_start != 0 => {
                return Err(GeoError::Parse(
                    "GML: XML declaration must come first".to_string(),
                ));
            }
            Ok(Event::Decl(decl)) => {
                validate_xml_declaration(&decl)
                    .ok_or_else(|| GeoError::Parse("GML: malformed XML declaration".to_string()))?;
            }
            Ok(Event::PI(pi)) => {
                if !std::str::from_utf8(pi.target())
                    .is_ok_and(|name| !name.eq_ignore_ascii_case("xml") && is_xml_name(name))
                    || !std::str::from_utf8(pi.content())
                        .is_ok_and(|content| content.chars().all(is_xml_char))
                {
                    return Err(GeoError::Parse(
                        "GML: malformed processing instruction".to_string(),
                    ));
                }
            }
            Ok(Event::DocType(_)) => {
                if seen_doctype || !stack.is_empty() || root.is_some() {
                    return Err(GeoError::Parse(
                        "GML: doctype allowed once before the root".to_string(),
                    ));
                }
                seen_doctype = true;
                let markup = &lex[event_start..reader.buffer_position() as usize];
                doctype_entities = read_doctype(markup)?;
            }
            Ok(Event::Start(e)) => {
                if stack.is_empty() && root.is_some() {
                    return Err(GeoError::Parse("GML: multiple root elements".to_string()));
                }
                if stack.len() >= MAX_ELEMENT_DEPTH {
                    return Err(GeoError::Parse("GML: elements nested too deeply".to_string()));
                }
                let mut node = read_element(&e, stack.last(), drawing)?;
                node.has_unchecked_attributes |= doctype_entities.is_none();
                stack.push(node);
            }
            Ok(Event::Text(t)) => {
                let decoded = t
                    .decode()
                    .map_err(|err| GeoError::Parse(format!("GML text error: {err}")))?;
                let txt = decoded.trim_matches(is_xml_whitespace);
                if txt.is_empty() {
                    continue;
                }
                let top = stack.last_mut().ok_or_else(|| {
                    GeoError::Parse("GML: character data outside the root element".to_string())
                })?;
                if !top.text.is_empty() {
                    top.text.push(' ');
                }
                top.text.push_str(txt);
            }
            Ok(Event::CData(_) | Event::GeneralRef(_)) if stack.is_empty() => {
                return Err(GeoError::Parse(
                    "GML: character data outside the root element".to_string(),
                ));
            }
            Ok(Event::CData(text)) => {
                let decoded = text
                    .decode()
                    .map_err(|err| GeoError::Parse(format!("GML text error: {err}")))?;
                if let Some(top) = stack.last_mut() {
                    top.has_unparsed_text |= !decoded.chars().all(is_xml_whitespace);
                }
            }
            Ok(Event::GeneralRef(reference)) => {
                if let Some(top) = stack.last_mut() {
                    match reference
                        .resolve_char_ref()
                        .map_err(|err| GeoError::Parse(format!("GML reference error: {err}")))?
                    {
                        Some(c) => top.has_unparsed_text |= !is_xml_whitespace(c),
                        None => {
                            let name = reference.decode().map_err(|err| {
                                GeoError::Parse(format!("GML reference error: {err}"))
                            })?;
                            let is_whitespace = doctype_entities
                                .as_ref()
                                .and_then(|entities| entities.get(name.as_ref()))
                                == Some(&true);
                            // Geometry builders may ignore verified whitespace and defer
                            // errors in unused metadata.
                            top.has_unresolved_entity |= !is_whitespace
                                && quick_xml::escape::resolve_xml_entity(&name).is_none();
                            top.has_unparsed_text |= !is_whitespace;
                        }
                    }
                }
            }
            Ok(Event::End(_)) => {
                let node = stack
                    .pop()
                    .ok_or_else(|| GeoError::Parse("GML: unbalanced end tag".to_string()))?;
                match stack.last_mut() {
                    Some(parent) => parent.children.push(node),
                    None => root = Some(node),
                }
            }
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err(GeoError::Parse("GML: unclosed element(s)".to_string()));
    }
    root.ok_or_else(|| GeoError::Parse("GML: no geometry element found".to_string()))
}

// ---- Stage 2: the geometry DOM -> geo_types ---------------------------------

/// Dispatches the root element by local name to the matching geometry builder.
fn build_geometry(node: &Node) -> Result<Geometry<f64>, GeoError> {
    // An unresolved entity directly in the geometry could supply positions or members.
    node.resolved_text()?;
    match node.name.as_str() {
        // Like WKT POINT EMPTY, an empty point uses geo-types' empty MultiPoint.
        "point" => Ok(match build_point(node)? {
            Some(point) => Geometry::Point(point),
            None => Geometry::MultiPoint(MultiPoint::new(vec![])),
        }),
        "linestring" => Ok(Geometry::LineString(build_linestring(node)?)),
        "polygon" => Ok(Geometry::Polygon(build_polygon(node)?)),
        "multipoint" => Ok(Geometry::MultiPoint(build_multipoint(node)?)),
        // GML-SF curves are LineStrings; MultiCurve aggregates them.
        "multicurve" | "multilinestring" => {
            Ok(Geometry::MultiLineString(build_multicurve(node)?))
        }
        // GML-SF surfaces are Polygons; MultiSurface aggregates them.
        "multisurface" | "multipolygon" => {
            Ok(Geometry::MultiPolygon(build_multisurface(node)?))
        }
        // A heterogeneous aggregate: the GML 3 `gml:MultiGeometry` and the GML 2
        // `gml:GeometryCollection`. An empty one is the empty geometry (R16).
        "multigeometry" | "geometrycollection" => {
            Ok(Geometry::GeometryCollection(build_geometrycollection(node)?))
        }
        // sq-47vu: real-GML-but-not-SF forms, parsed additively (see
        // the module header). gml:Envelope -> a bbox Polygon; gml:Curve /
        // gml:Surface with arc segments -> arc densification.
        "envelope" => Ok(Geometry::Polygon(build_envelope(node)?)),
        "curve" => Ok(Geometry::LineString(build_curve(node)?)),
        "surface" => Ok(Geometry::Polygon(build_surface(node)?)),
        other => Err(GeoError::Parse(format!(
            "unrecognised GML geometry element <{other}>"
        ))),
    }
}

fn has_empty_pos_list(node: &Node) -> bool {
    // GML declares `count` as a positive integer, so a blank list omits it.
    !node.has_character_data()
        && matches!(node.children.as_slice(), [list]
            if list.name == "poslist" && !list.has_character_data()
                && !list.has_unchecked_attributes
                && list.position_count.is_none() && list.children.is_empty())
}

/// Parses a whitespace/comma-separated coordinate run into `(x, y)` pairs at the
/// given coordinate `dim`ension.
///
/// GML `gml:posList` / `gml:pos` use whitespace separators; the GML 2
/// `gml:coordinates` element uses `,` between the ordinates of a tuple and
/// (by default) a space between tuples. We accept both by treating `,` as a
/// separator too — adequate for the SF profile (default cs/ts).
///
/// `dim` is the per-tuple ordinate count from the nearest `srsDimension`
/// (`2` when none was declared, preserving the historical 2-D behaviour). For
/// `dim == 3` the third ordinate (Z) is parsed then **dropped**: the crate's
/// geometry model is 2-D, so 3-D coordinates are projected onto the XY plane
/// (documented in the module header). sq-47vu
fn parse_coords(node: &Node, dim: usize) -> Result<Vec<Coord<f64>>, GeoError> {
    if node.drawing && (node.has_unparsed_text || !node.children.is_empty()) {
        return Err(GeoError::Parse("Unparsed GML coordinate content".into()));
    }
    let nums: Vec<f64> = node
        .resolved_text()?
        .split([' ', '\t', '\n', '\r', ','])
        .filter(|t| !t.is_empty())
        .map(|t| {
            t.parse::<f64>()
                .map_err(|_| GeoError::Parse(format!("GML: non-numeric ordinate {t:?}")))
        })
        .collect::<Result<_, _>>()?;
    if nums.is_empty() {
        return Err(GeoError::Parse("GML: empty coordinate list".to_string()));
    }
    if dim < 2 || !nums.len().is_multiple_of(dim) {
        return Err(GeoError::Parse(format!(
            "GML: ordinate count {} is not a multiple of srsDimension {}",
            nums.len(),
            dim
        )));
    }
    if node.drawing {
        let expected = match node.name.as_str() {
            "pos" | "lowercorner" | "uppercorner" => Some(1),
            "poslist" => node.position_count,
            _ => None,
        };
        if expected.is_some_and(|n| n != nums.len() / dim) {
            return Err(GeoError::Parse(format!(
                "Wrong position count in <{}>",
                node.name
            )));
        }
    }
    // Take the first two ordinates (X, Y) of each `dim`-wide tuple; any Z (and
    // beyond) is projected out.
    Ok(nums.chunks_exact(dim).map(|p| Coord { x: p[0], y: p[1] }).collect())
}

/// The coordinate run of a positional element, from any of the SF spellings:
/// `gml:posList`, one-or-more `gml:pos`, or the GML 2 `gml:coordinates`. The
/// effective coordinate dimension is the element's own (a `gml:pos` /
/// `gml:posList` may carry its own `srsDimension`) else the inherited one.
fn coords_of(node: &Node) -> Result<Vec<Coord<f64>>, GeoError> {
    let inline = node.resolved_text()?;
    if node.drawing {
        let sources = usize::from(node.has_character_data())
            + usize::from(node.child("pos").is_some())
            + node.children_named("poslist").count()
            + node.children_named("coordinates").count();
        if sources > 1 {
            return Err(GeoError::Parse(format!(
                "Conflicting positions in <{}>",
                node.name
            )));
        }
    }
    if let Some(pl) = node.child("poslist") {
        return parse_coords(pl, pl.dim);
    }
    if let Some(c) = node.child("coordinates") {
        // GML 2 separates tuples with whitespace. Keep the legacy query reader's pairs.
        let mut width = 2;
        if node.drawing {
            for (i, tuple) in c.resolved_text()?.split_ascii_whitespace().enumerate() {
                let mut fields = tuple.split(',');
                let count = fields.clone().count();
                if i == 0 {
                    width = count;
                }
                if count != width || fields.any(str::is_empty) {
                    return Err(GeoError::Parse("Inconsistent GML coordinate tuples".into()));
                }
            }
        }
        return parse_coords(c, width);
    }
    let pos: Vec<&Node> = node.children_named("pos").collect();
    if !pos.is_empty() {
        let mut out = Vec::new();
        for p in pos {
            out.extend(parse_coords(p, p.dim)?);
        }
        return Ok(out);
    }
    // A bare element carrying inline text (some encoders put it directly).
    if !inline.is_empty() {
        return parse_coords(node, node.dim);
    }
    Err(GeoError::Parse(format!(
        "GML <{}>: no gml:pos / gml:posList / gml:coordinates",
        node.name
    )))
}

fn build_point(node: &Node) -> Result<Option<Point<f64>>, GeoError> {
    if has_empty_pos_list(node) {
        return Ok(None);
    }
    let coords = coords_of(node)?;
    if coords.len() != 1 {
        return Err(GeoError::Parse(format!(
            "GML gml:Point must have exactly one coordinate, got {}",
            coords.len()
        )));
    }
    Ok(Some(Point::from(coords[0])))
}

fn build_linestring(node: &Node) -> Result<LineString<f64>, GeoError> {
    if has_empty_pos_list(node) {
        return Ok(LineString::new(vec![]));
    }
    let coords = coords_of(node)?;
    if coords.len() < 2 {
        return Err(GeoError::Parse(
            "GML gml:LineString needs at least two coordinates".to_string(),
        ));
    }
    Ok(LineString::new(coords))
}

/// A `gml:LinearRing` (or the bare positional content of a boundary wrapper).
fn build_ring(node: &Node) -> Result<LineString<f64>, GeoError> {
    // The ring may be the node itself (a LinearRing) or wrapped in
    // exterior/interior/outerBoundaryIs/innerBoundaryIs holding a LinearRing.
    let ring_node = match node.child("linearring") {
        Some(ring) => {
            node.drawn_whole()?;
            ring
        }
        None => node,
    };
    let coords = coords_of(ring_node)?;
    if coords.len() < 4 || (node.drawing && coords.first() != coords.last()) {
        return Err(GeoError::Parse(
            "GML gml:LinearRing needs at least four coordinates (closed ring)".to_string(),
        ));
    }
    Ok(LineString::new(coords))
}

fn exterior(node: &Node) -> Result<&Node, GeoError> {
    let mut rings = node
        .children_named("exterior")
        .chain(node.children_named("outerboundaryis"));
    let ring = rings
        .next()
        .ok_or_else(|| GeoError::Parse(format!("GML <{}> missing gml:exterior ring", node.name)))?;
    if node.drawing && rings.next().is_some() {
        return Err(GeoError::Parse("Multiple GML exterior rings".into()));
    }
    Ok(ring)
}

fn build_polygon(node: &Node) -> Result<Polygon<f64>, GeoError> {
    let ext_wrap = exterior(node)?;
    let exterior = build_ring(ext_wrap)?;

    // Interiors: gml:interior (GML 3) or gml:innerBoundaryIs (GML 2).
    let mut interiors = Vec::new();
    for wrap in node
        .children_named("interior")
        .chain(node.children_named("innerboundaryis"))
    {
        interiors.push(build_ring(wrap)?);
    }
    Ok(Polygon::new(exterior, interiors))
}

fn build_multipoint(node: &Node) -> Result<MultiPoint<f64>, GeoError> {
    let mut points = Vec::new();
    // gml:pointMember (one Point each) and gml:pointMembers (many Points).
    for member in node
        .children_named("pointmember")
        .chain(node.children_named("pointmembers"))
    {
        for p in member.member_children(Some("point"))? {
            points.extend(build_point(p)?);
        }
    }
    // An empty gml:MultiPoint is the empty geometry (R16), not an error.
    Ok(MultiPoint::new(points))
}

fn build_multicurve(node: &Node) -> Result<MultiLineString<f64>, GeoError> {
    let mut lines = Vec::new();
    // gml:curveMember / gml:curveMembers (MultiCurve) and the GML 2
    // gml:lineStringMember (MultiLineString) each wrap a gml:LineString.
    for member in node
        .children_named("curvemember")
        .chain(node.children_named("linestringmember"))
        .chain(node.children_named("curvemembers"))
    {
        for ls in member.member_children(Some("linestring"))? {
            lines.push(build_linestring(ls)?);
        }
    }
    // Empty members add no positions, and a WKT MultiLineString needs
    // coordinate tuples for each populated member.
    lines.retain(|line| !line.0.is_empty());
    Ok(MultiLineString::new(lines))
}

fn build_multisurface(node: &Node) -> Result<MultiPolygon<f64>, GeoError> {
    let mut polys = Vec::new();
    // gml:surfaceMember / gml:surfaceMembers (MultiSurface) and the GML 2
    // gml:polygonMember (MultiPolygon) each wrap a gml:Polygon.
    for member in node
        .children_named("surfacemember")
        .chain(node.children_named("polygonmember"))
        .chain(node.children_named("surfacemembers"))
    {
        for poly in member.member_children(Some("polygon"))? {
            polys.push(build_polygon(poly)?);
        }
    }
    // An empty gml:MultiSurface is the empty geometry (R16), not an error.
    Ok(MultiPolygon::new(polys))
}

/// A `gml:MultiGeometry` / `gml:GeometryCollection`: every `gml:geometryMember`
/// (or `gml:geometryMembers`) recursively built. An empty one is the empty
/// geometry (R16). sq-mzmh
fn build_geometrycollection(node: &Node) -> Result<GeometryCollection<f64>, GeoError> {
    let mut geoms = Vec::new();
    for member in node
        .children_named("geometrymember")
        .chain(node.children_named("geometrymembers"))
    {
        for child in member.member_children(None)? {
            geoms.push(build_geometry(child)?);
        }
    }
    Ok(GeometryCollection(geoms))
}

// ---- Beyond GML-SF: Envelope, arc-segment Curve/Surface (sq-47vu) -

/// The fixed angular resolution at which circular arcs are densified to a
/// polyline: at most this many DEGREES of arc per chord. A smaller value means a
/// closer polyline approximation and more vertices; `5°` keeps the worst-case
/// chord-to-arc sagitta error under ~0.1% of the radius while staying cheap. The
/// densified geometry is an APPROXIMATION — there is no true circular-arc type in
/// the 2-D `geo_types` model — so any downstream topology/length/area is accurate
/// only to this resolution. This is deliberately NOT tunable in v1 (the gmlLiteral
/// profile is GML-SF, which has no arcs at all; this is a best-effort ingest of
/// real-world non-SF GML).
pub const ARC_STEP_DEG: f64 = 5.0;

/// `gml:Envelope` -> the bbox rectangle [`Polygon`]. The corners come from
/// `gml:lowerCorner` (min X, min Y) and `gml:upperCorner` (max X, max Y); some
/// encoders instead give two `gml:pos`, which we accept as a fallback. The result
/// is the closed 5-point ring `(minx miny) (maxx miny) (maxx maxy) (minx maxy)
/// (minx miny)`. Axis-order normalisation (EPSG:4326 swap) is applied uniformly
/// by the caller, exactly as for every other geometry.
fn build_envelope(node: &Node) -> Result<Polygon<f64>, GeoError> {
    let corner = |which: &str| -> Result<Option<Coord<f64>>, GeoError> {
        match node.child(which) {
            Some(c) => {
                let pts = parse_coords(c, c.dim)?;
                let p = pts.first().ok_or_else(|| {
                    GeoError::Parse(format!("GML gml:Envelope <{}> has no coordinate", which))
                })?;
                Ok(Some(*p))
            }
            None => Ok(None),
        }
    };
    let (lower, upper) = match (corner("lowercorner")?, corner("uppercorner")?) {
        (Some(l), Some(u)) => (l, u),
        _ => {
            // Fallback: two gml:pos children (lower then upper).
            let pos: Vec<&Node> = node.children_named("pos").collect();
            if pos.len() == 2 {
                let l = *parse_coords(pos[0], pos[0].dim)?.first().ok_or_else(|| {
                    GeoError::Parse("GML gml:Envelope: empty gml:pos".to_string())
                })?;
                let u = *parse_coords(pos[1], pos[1].dim)?.first().ok_or_else(|| {
                    GeoError::Parse("GML gml:Envelope: empty gml:pos".to_string())
                })?;
                (l, u)
            } else {
                return Err(GeoError::Parse(
                    "GML gml:Envelope needs gml:lowerCorner + gml:upperCorner (or two gml:pos)"
                        .to_string(),
                ));
            }
        }
    };
    let (minx, miny) = (lower.x, lower.y);
    let (maxx, maxy) = (upper.x, upper.y);
    let ring = LineString::new(vec![
        Coord { x: minx, y: miny },
        Coord { x: maxx, y: miny },
        Coord { x: maxx, y: maxy },
        Coord { x: minx, y: maxy },
        Coord { x: minx, y: miny },
    ]);
    Ok(Polygon::new(ring, vec![]))
}

/// `gml:Curve` -> a single densified [`LineString`]. A curve is a sequence of
/// `gml:segments` whose members are joined end-to-end. Each segment is either a
/// `gml:LineStringSegment` (linear, taken verbatim) or an arc form
/// (`gml:Arc` / `gml:ArcString` / `gml:CircularArcByCenterPoint`) densified to a
/// polyline at [`ARC_STEP_DEG`].
fn build_curve(node: &Node) -> Result<LineString<f64>, GeoError> {
    let segments = node.sole_child("segments")?.ok_or_else(|| {
        GeoError::Parse("GML gml:Curve missing gml:segments".to_string())
    })?;
    let coords = densify_segments(&segments.children)?;
    if coords.len() < 2 {
        return Err(GeoError::Parse(
            "GML gml:Curve produced fewer than two coordinates".to_string(),
        ));
    }
    Ok(LineString::new(coords))
}

/// Builds the joined-and-densified coordinate run for a list of curve SEGMENT
/// elements (the children of `gml:segments`, or of a `gml:Ring`'s curve member).
/// Consecutive segments share a boundary point, so the duplicate start of each
/// following segment is dropped.
fn densify_segments(segs: &[Node]) -> Result<Vec<Coord<f64>>, GeoError> {
    let mut out: Vec<Coord<f64>> = Vec::new();
    let mut any = false;
    for seg in segs {
        let seg_coords = match seg.name.as_str() {
            // Linear / geodesic segment: its control points ARE the polyline
            // vertices (a 2-D geodesic between two points is the chord).
            "linestringsegment" | "geodesicstring" => coords_of(seg)?,
            // Arc forms through control points (point triples).
            "arc" | "arcstring" => densify_arc_string(&coords_of(seg)?)?,
            // Centre + radius + start/end angle.
            "circulararcbycenterpoint" | "arcbycenterpoint" => {
                densify_arc_by_center(seg)?
            }
            other => {
                return Err(GeoError::Unsupported(format!(
                    "GML curve segment <{other}> not supported (linear / Arc / ArcString / \
                     CircularArcByCenterPoint only)"
                )))
            }
        };
        append_joined(&mut out, seg_coords);
        any = true;
    }
    if !any {
        return Err(GeoError::Parse("GML gml:segments has no segment".to_string()));
    }
    Ok(out)
}

/// Is this the same vertex? The computed end of an arc is seldom exactly the written start of
/// the next segment, and both together would give the curve a tiny spike.
fn same_vertex(a: Coord<f64>, b: Coord<f64>) -> bool {
    (a.x - b.x).abs() <= 1e-9 && (a.y - b.y).abs() <= 1e-9
}

/// Appends `next` onto `out`, dropping a leading point that coincides with the
/// current tail (segments share their boundary vertex).
fn append_joined(out: &mut Vec<Coord<f64>>, next: Vec<Coord<f64>>) {
    let shared = matches!((out.last(), next.first()), (Some(&a), Some(&b)) if same_vertex(a, b));
    out.extend(next.into_iter().skip(usize::from(shared)));
}

/// Densifies a `gml:Arc` / `gml:ArcString`: a poly-arc through control points,
/// each consecutive (start, mid, end) TRIPLE (stepping by two) defining one
/// circular arc. `gml:Arc` is the degenerate case of exactly three points.
fn densify_arc_string(pts: &[Coord<f64>]) -> Result<Vec<Coord<f64>>, GeoError> {
    // An Arc/ArcString is one or more 3-point arcs sharing endpoints, so the
    // control-point count is odd and at least 3 (3, 5, 7, ...).
    if pts.len() < 3 || pts.len().is_multiple_of(2) {
        return Err(GeoError::Parse(format!(
            "GML Arc/ArcString needs an odd number (>=3) of control points, got {}",
            pts.len()
        )));
    }
    let mut out: Vec<Coord<f64>> = vec![pts[0]];
    let mut i = 0;
    while i + 2 < pts.len() {
        let arc = densify_three_point_arc(pts[i], pts[i + 1], pts[i + 2]);
        // The first vertex of `arc` is `pts[i]`, already the current tail.
        append_joined(&mut out, arc);
        i += 2;
    }
    Ok(out)
}

/// The polyline through three points `(a, b, c)` along the circular arc that
/// passes through all three, sampled at most [`ARC_STEP_DEG`] degrees apart. If
/// the three points are collinear (no finite circumcentre) the arc degenerates to
/// the two chords `a-b-c`.
fn densify_three_point_arc(a: Coord<f64>, b: Coord<f64>, c: Coord<f64>) -> Vec<Coord<f64>> {
    // Circumcentre of triangle abc (intersection of perpendicular bisectors).
    // d = 2 * (ax(by-cy) + bx(cy-ay) + cx(ay-by)); collinear when d ~ 0.
    let d = 2.0 * (a.x * (b.y - c.y) + b.x * (c.y - a.y) + c.x * (a.y - b.y));
    if d.abs() < 1e-12 {
        return vec![a, b, c]; // collinear: just the chords
    }
    let a2 = a.x * a.x + a.y * a.y;
    let b2 = b.x * b.x + b.y * b.y;
    let c2 = c.x * c.x + c.y * c.y;
    let ux = (a2 * (b.y - c.y) + b2 * (c.y - a.y) + c2 * (a.y - b.y)) / d;
    let uy = (a2 * (c.x - b.x) + b2 * (a.x - c.x) + c2 * (b.x - a.x)) / d;
    let center = Coord { x: ux, y: uy };
    let r = ((a.x - ux).powi(2) + (a.y - uy).powi(2)).sqrt();

    let ang = |p: Coord<f64>| (p.y - center.y).atan2(p.x - center.x);
    let a_ang = ang(a);
    let b_ang = ang(b);
    let c_ang = ang(c);

    // Direction: does going a->b->c sweep counter-clockwise (positive cross)?
    let cross = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
    let ccw = cross > 0.0;

    // Total sweep a->c in the chosen direction, validated to pass through b.
    let sweep = directed_sweep(a_ang, c_ang, ccw);
    let to_b = directed_sweep(a_ang, b_ang, ccw);
    // If b is not between a and c in this direction, the geometry is ill-posed;
    // fall back to the chords rather than producing a wrong-way arc. They also keep a
    // coordinate that is not finite, for the check of the whole geometry.
    if !r.is_finite() || to_b > sweep + 1e-9 {
        return vec![a, b, c];
    }

    let step = ARC_STEP_DEG.to_radians();
    let n = (sweep / step).ceil().max(1.0) as usize;
    // The arc has its two ends exactly as they are written.
    let mut out = Vec::with_capacity(n + 1);
    out.push(a);
    for k in 1..n {
        let t = sweep * (k as f64) / (n as f64);
        let theta = if ccw { a_ang + t } else { a_ang - t };
        out.push(Coord { x: center.x + r * theta.cos(), y: center.y + r * theta.sin() });
    }
    out.push(c);
    out
}

/// The positive sweep angle (in `[0, 2π)`) from `from` to `to` going CCW, or its
/// complement going CW.
fn directed_sweep(from: f64, to: f64, ccw: bool) -> f64 {
    let two_pi = std::f64::consts::TAU;
    let mut delta = if ccw { to - from } else { from - to };
    while delta < 0.0 {
        delta += two_pi;
    }
    while delta >= two_pi {
        delta -= two_pi;
    }
    delta
}

/// Densifies a `gml:CircularArcByCenterPoint` / `gml:ArcByCenterPoint`: a centre
/// (`gml:pos`), a `gml:radius`, and `gml:startAngle` / `gml:endAngle` in degrees.
/// GML measures these angles counter-clockwise from the +X axis. A full circle
/// (start == end) sweeps the whole 360°. Of an arc of several turns, only the first turn
/// and the remainder are kept.
fn densify_arc_by_center(seg: &Node) -> Result<Vec<Coord<f64>>, GeoError> {
    let center_node = seg
        .child("pos")
        .ok_or_else(|| GeoError::Parse("GML ArcByCenterPoint missing gml:pos centre".to_string()))?;
    let center = *parse_coords(center_node, center_node.dim)?
        .first()
        .ok_or_else(|| GeoError::Parse("GML ArcByCenterPoint: empty centre".to_string()))?;
    let num = |name: &str| -> Result<f64, GeoError> {
        let node = seg
            .child(name)
            .ok_or_else(|| GeoError::Parse(format!("GML ArcByCenterPoint missing gml:{}", name)))?;
        node.resolved_text()?
            .trim()
            .parse::<f64>()
            .map_err(|_| GeoError::Parse(format!("GML ArcByCenterPoint: non-numeric gml:{}", name)))
    };
    let radius = num("radius")?;
    if !radius.is_finite() || radius <= 0.0 {
        return Err(GeoError::Parse(
            "GML ArcByCenterPoint: radius must be a positive number".to_string(),
        ));
    }
    let start = num("startangle")?.to_radians();
    // A missing endAngle, or endAngle == startAngle, is a full circle.
    let end = match seg.child("endangle") {
        Some(n) => n
            .resolved_text()?
            .trim()
            .parse::<f64>()
            .map_err(|_| GeoError::Parse("GML ArcByCenterPoint: non-numeric gml:endAngle".to_string()))?
            .to_radians(),
        None => start + std::f64::consts::TAU,
    };
    let mut sweep = end - start;
    if sweep.abs() < 1e-12 {
        sweep = std::f64::consts::TAU; // start == end -> full circle
    }
    if !sweep.is_finite() {
        return Err(GeoError::Parse("GML ArcByCenterPoint: angles must be finite".to_string()));
    }
    if sweep.abs() > std::f64::consts::TAU {
        sweep = sweep % std::f64::consts::TAU + std::f64::consts::TAU.copysign(sweep);
    }
    let step = ARC_STEP_DEG.to_radians();
    let n = (sweep.abs() / step).ceil().max(1.0) as usize;
    let mut out = Vec::with_capacity(n + 1);
    for k in 0..=n {
        let theta = start + sweep * (k as f64) / (n as f64);
        out.push(Coord { x: center.x + radius * theta.cos(), y: center.y + radius * theta.sin() });
    }
    Ok(out)
}

/// `gml:Surface` -> a single [`Polygon`]. A surface is `gml:patches` of (in the
/// near-SF case) ONE `gml:PolygonPatch`, whose `gml:exterior` / `gml:interior`
/// boundaries are rings that may themselves contain arc segments (a `gml:Ring`
/// wrapping curve members) and are densified the same way. Only the first patch
/// is taken (a multi-patch surface is beyond a single `geo_types::Polygon`). Drawing
/// refuses such a surface instead.
fn build_surface(node: &Node) -> Result<Polygon<f64>, GeoError> {
    let patches = node.sole_child("patches")?.ok_or_else(|| {
        GeoError::Parse("GML gml:Surface missing gml:patches".to_string())
    })?;
    patches.drawn_whole()?;
    let patch = patches
        .child("polygonpatch")
        .or_else(|| patches.child("rectangle"))
        .ok_or_else(|| {
            GeoError::Unsupported(
                "GML gml:Surface: only gml:PolygonPatch patches supported".to_string(),
            )
        })?;
    let ext_wrap = exterior(patch)?;
    let exterior = build_surface_ring(ext_wrap)?;
    let mut interiors = Vec::new();
    for wrap in patch
        .children_named("interior")
        .chain(patch.children_named("innerboundaryis"))
    {
        interiors.push(build_surface_ring(wrap)?);
    }
    Ok(Polygon::new(exterior, interiors))
}

/// A patch boundary ring: either a plain `gml:LinearRing` (handled by the SF
/// [`build_ring`]) or a `gml:Ring` whose `gml:curveMember`s carry arc segments,
/// which are densified and joined into one closed ring.
fn build_surface_ring(wrap: &Node) -> Result<LineString<f64>, GeoError> {
    if wrap.child("linearring").is_some() {
        return build_ring(wrap);
    }
    if let Some(ring) = wrap.child("ring") {
        wrap.drawn_whole()?;
        let mut coords: Vec<Coord<f64>> = Vec::new();
        for member in ring.children_named("curvemember") {
            member.drawn_whole()?;
            let curve = member.child("curve").ok_or_else(|| {
                GeoError::Unsupported(
                    "GML gml:Ring member is not a gml:Curve".to_string(),
                )
            })?;
            let segments = curve.sole_child("segments")?.ok_or_else(|| {
                GeoError::Parse("GML gml:Curve in ring missing gml:segments".to_string())
            })?;
            append_joined(&mut coords, densify_segments(&segments.children)?);
        }
        if coords.len() < 4 {
            return Err(GeoError::Parse(
                "GML gml:Ring produced fewer than four coordinates".to_string(),
            ));
        }
        // Close the ring if the densified arcs did not return exactly to start.
        let (first, last) = (coords[0], coords.len() - 1);
        if same_vertex(first, coords[last]) {
            coords[last] = first;
        } else {
            coords.push(first);
        }
        return Ok(LineString::new(coords));
    }
    // A bare LinearRing-less boundary: try the SF ring builder (handles inline pos).
    build_ring(wrap)
}
