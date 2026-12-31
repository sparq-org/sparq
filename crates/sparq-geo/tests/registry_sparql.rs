//! `geof:` functions through REAL SPARQL: every test parses a query with
//! `geof:` IRIs in FILTER / BIND / SELECT expressions and runs it on
//! sparq-engine via `query_with_functions(…, &geof_registry())` — the wiring a
//! GeoSPARQL user actually exercises (engine `Function::Custom` dispatch ->
//! registry -> `geof::lex`).
#![cfg(feature = "engine")]

use oxrdf::{Literal, Term};
use sparq_core::Graph;
use sparq_engine::query_with_functions;
use sparq_geo::{geof_registry, parse_gml_literal, parse_wkt_literal};

const PREFIXES: &str = "PREFIX geof: <http://www.opengis.net/def/function/geosparql/> \
                        PREFIX uom:  <http://www.opengis.net/def/uom/OGC/1.0/> \
                        PREFIX ex:   <http://ex/> ";

/// Three cities (points) and two areas (polygons): the UK box contains London,
/// the France box contains Paris and Lyon.
fn cities() -> Graph {
    Graph::load_str(
        r#"
        @prefix geo: <http://www.opengis.net/ont/geosparql#> .
        @prefix ex:  <http://ex/> .
        ex:london ex:loc  "POINT(-0.1278 51.5074)"^^geo:wktLiteral .
        ex:paris  ex:loc  "POINT(2.3522 48.8566)"^^geo:wktLiteral .
        ex:lyon   ex:loc  "POINT(4.8357 45.7640)"^^geo:wktLiteral .
        ex:uk     ex:area "POLYGON((-6 50, 2 50, 2 59, -6 59, -6 50))"^^geo:wktLiteral .
        ex:france ex:area "POLYGON((-1 42.5, 7 42.5, 7 51, -1 51, -1 42.5))"^^geo:wktLiteral .
        "#,
        "turtle",
    )
    .unwrap()
}

fn names(r: &sparq_engine::QueryResult, col: usize) -> Vec<String> {
    r.rows.iter().map(|row| row[col].as_ref().unwrap().to_string()).collect()
}

fn assert_sf_equals(a: &str, b: &str, expected: Option<bool>) {
    let result = query_with_functions(
        &Graph::default(),
        &format!(
            "{PREFIXES}
             PREFIX geo: <http://www.opengis.net/ont/geosparql#>
             PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
             SELECT (xsd:boolean(?forward) AS ?equals) ?reverse WHERE {{
               VALUES (?a ?b) {{ ({a} {b}) }}
               BIND(geof:sfEquals(?a, ?b) AS ?forward)
               BIND(geof:sfEquals(?b, ?a) AS ?reverse)
             }}"
        ),
        &geof_registry(),
    )
    .unwrap();
    let expected = expected.map(|value| Term::Literal(Literal::from(value)));
    assert_eq!(
        result.rows,
        vec![vec![expected.clone(), expected]],
        "{a} vs {b}"
    );
}

const EMPTY_WKT: &str = r#"""^^geo:wktLiteral"#;
const EMPTY_GML: &str = r#"""^^geo:gmlLiteral"#;
const EMPTY_GML_POINT: &str =
    r#"'<Point xmlns="http://www.opengis.net/gml"><posList/></Point>'^^geo:gmlLiteral"#;
const EMPTY_GML_LINE: &str = r#"'<LineString xmlns="http://www.opengis.net/gml"><posList></posList></LineString>'^^geo:gmlLiteral"#;

#[test]
fn sf_equals_empty_wkt() {
    assert_sf_equals(
        EMPTY_WKT,
        r#""LINESTRING EMPTY"^^geo:wktLiteral"#,
        Some(true),
    );
    assert_sf_equals(EMPTY_WKT, r#""POINT EMPTY"^^geo:wktLiteral"#, Some(true));
    assert_sf_equals(EMPTY_WKT, r#""POINT(0 0)"^^geo:wktLiteral"#, Some(false));
}

#[test]
fn sf_equals_empty_gml() {
    assert_sf_equals(EMPTY_GML, EMPTY_GML_LINE, Some(true));
    assert_sf_equals(EMPTY_GML, EMPTY_GML_POINT, Some(true));
}

#[test]
fn sf_equals_empty_gml_with_cdata_or_character_references() {
    for content in ["<![CDATA[]]>", r"<![CDATA[ \t\n]]>", "&#32;", "&#x9;"] {
        let gml = format!(
            "'<gml:Point><gml:posList>{content}</gml:posList></gml:Point>'^^geo:gmlLiteral"
        );
        assert_sf_equals(EMPTY_GML, &gml, Some(true));
    }
}

#[test]
fn sf_equals_requires_one_gml_root() {
    for invalid in [
        r#"'<junk/><gml:Point><gml:posList/></gml:Point>'^^geo:gmlLiteral"#,
        r#"'<gml:Point><gml:posList/></gml:Point><gml:MultiPoint/>'^^geo:gmlLiteral"#,
        r#"'junk<gml:Point><gml:posList/></gml:Point>'^^geo:gmlLiteral"#,
        r#"'<gml:Point><gml:posList/></gml:Point>junk'^^geo:gmlLiteral"#,
        r#"'<gml:Point><gml:posList/></gml:Point><![CDATA[ ]]>'^^geo:gmlLiteral"#,
        r#"'&#32;<gml:Point><gml:posList/></gml:Point>'^^geo:gmlLiteral"#,
        r#"'<gml:Point><gml:posList/></gml:Point>\u00A0'^^geo:gmlLiteral"#,
    ] {
        assert_sf_equals(EMPTY_GML, invalid, None);
    }
    assert_sf_equals(
        EMPTY_GML,
        r#"'<?xml version="1.0"?> <!-- before --> <gml:Point><gml:posList/></gml:Point> <?after?>'^^geo:gmlLiteral"#,
        Some(true),
    );
}

#[test]
fn sf_equals_rejects_malformed_empty_gml_attributes() {
    for invalid in [
        r#"'<gml:Point><gml:posList srsDimension="2" srsDimension="2"/></gml:Point>'^^geo:gmlLiteral"#,
        r#"'<gml:Point><gml:posList srsDimension=2/></gml:Point>'^^geo:gmlLiteral"#,
        r#"'<gml:Point><gml:posList label="a<b"/></gml:Point>'^^geo:gmlLiteral"#,
    ] {
        assert_sf_equals(EMPTY_GML, invalid, None);
    }
    assert_sf_equals(
        EMPTY_GML,
        r#"'<gml:Point label="a&lt;b &amp; c"><gml:posList/></gml:Point>'^^geo:gmlLiteral"#,
        Some(true),
    );
}

#[test]
fn sf_equals_rejects_undeclared_entities_in_empty_gml_attributes() {
    for invalid in [
        r#"'<gml:Point label="&unknown;"><gml:posList/></gml:Point>'^^geo:gmlLiteral"#,
        r#"'<gml:LineString><gml:posList label="&unknown;"/></gml:LineString>'^^geo:gmlLiteral"#,
        r#"'<gml:MultiPoint><gml:pointMember label="&unknown;"><gml:Point><gml:posList/></gml:Point></gml:pointMember></gml:MultiPoint>'^^geo:gmlLiteral"#,
    ] {
        assert_sf_equals(EMPTY_GML, invalid, None);
    }
}

#[test]
fn sf_equals_requires_xml_declaration_at_the_start() {
    for invalid in [
        r#"'<Point xmlns="http://www.opengis.net/gml"><posList/></Point><?xml version="1.0"?>'^^geo:gmlLiteral"#,
        r#"' <?xml version="1.0"?><gml:Point><gml:posList/></gml:Point>'^^geo:gmlLiteral"#,
        r#"'<?xml version="1.0"?><?xml version="1.0"?><gml:Point><gml:posList/></gml:Point>'^^geo:gmlLiteral"#,
    ] {
        assert_sf_equals(EMPTY_GML, invalid, None);
    }
}

#[test]
fn sf_equals_validates_xml_declaration() {
    for invalid in [
        r#"<?xml encoding="UTF-8"?>"#,
        r#"<?xml encoding="UTF-8" version="1.0"?>"#,
        r#"<?xml version "1.0"?>"#,
        r#"<?xml version=1.0?>"#,
        r#"<?xml version="1.0?>"#,
        r#"<?xml version="2.0"?>"#,
        r#"<?xml version="1."?>"#,
        r#"<?xml version="1.a"?>"#,
        r#"<?xml version="1.0" version="1.0"?>"#,
        r#"<?xml version="1.0"encoding="UTF-8"?>"#,
        r#"<?xml version="1.0" encoding=""?>"#,
        r#"<?xml version="1.0" encoding="8-UTF"?>"#,
        r#"<?xml version="1.0" encoding="UTF/8"?>"#,
        r#"<?xml version="1.0" standalone="maybe"?>"#,
        r#"<?xml version="1.0" standalone="yes" encoding="UTF-8"?>"#,
        r#"<?XML version="1.0"?>"#,
    ] {
        let gml = format!(
            r#"'{invalid}<LineString xmlns="http://www.opengis.net/gml"><posList/></LineString>'^^geo:gmlLiteral"#
        );
        assert_sf_equals(EMPTY_GML, &gml, None);
    }
    assert_sf_equals(
        EMPTY_GML,
        r#"'''<?xml version = '1.0' encoding = "UTF-8" standalone = 'yes' ?>\n<LineString xmlns="http://www.opengis.net/gml"><posList/></LineString>'''^^geo:gmlLiteral"#,
        Some(true),
    );
}

#[test]
fn sf_equals_allows_one_doctype_in_the_prolog() {
    for invalid in [
        r#"'<Point xmlns="http://www.opengis.net/gml"><posList><!DOCTYPE Point></posList></Point>'^^geo:gmlLiteral"#,
        r#"'<Point xmlns="http://www.opengis.net/gml"><posList/></Point><!DOCTYPE Point>'^^geo:gmlLiteral"#,
        r#"'<!DOCTYPE Point><!DOCTYPE Point><Point xmlns="http://www.opengis.net/gml"><posList/></Point>'^^geo:gmlLiteral"#,
    ] {
        assert_sf_equals(EMPTY_GML, invalid, None);
    }
    assert_sf_equals(
        EMPTY_GML,
        r#"'<?xml version="1.0"?><!-- before --><!DOCTYPE Point><Point xmlns="http://www.opengis.net/gml"><posList><!-- inside --></posList></Point><!-- after -->'^^geo:gmlLiteral"#,
        Some(true),
    );
}

#[test]
fn sf_equals_rejects_malformed_xml_comments() {
    assert_sf_equals(
        EMPTY_GML,
        r#"'<gml:Point><gml:posList><!-- invalid -- comment --></gml:posList></gml:Point>'^^geo:gmlLiteral"#,
        None,
    );
}

#[test]
fn sf_equals_skips_entity_references_in_gml_metadata() {
    let point = r#""POINT(1 2)"^^geo:wktLiteral"#;
    assert_sf_equals(
        point,
        r#"'<!DOCTYPE Point [<!ENTITY label "sample">]><Point xmlns="http://www.opengis.net/gml"><description>&label;</description><pos>1 2</pos></Point>'^^geo:gmlLiteral"#,
        Some(true),
    );
    assert_sf_equals(
        point,
        r#"'<!DOCTYPE Point [<!ENTITY label "sample">]><Point xmlns="http://www.opengis.net/gml"><pos>1 &label; 2</pos></Point>'^^geo:gmlLiteral"#,
        None,
    );
}

#[test]
fn sf_equals_accepts_whitespace_entities_around_gml_geometry_children() {
    let point = r#""POINT(1 2)"^^geo:wktLiteral"#;
    let coords = r#"<Point xmlns="http://www.opengis.net/gml">&ws;<pos>1 2</pos>&ws;</Point>"#;
    let member =
        format!("<MultiPoint>&ws;<pointMember>&ws;{coords}&ws;</pointMember></MultiPoint>");
    for (root, geometry) in [("Point", coords), ("MultiPoint", &member)] {
        let gml = format!(
            r#"'<!DOCTYPE {root} [<!ENTITY ws " ">]>{geometry}'^^geo:gmlLiteral"#
        );
        assert_sf_equals(point, &gml, Some(true));
    }
}

#[test]
fn sf_equals_rejects_unresolved_or_non_whitespace_gml_entities() {
    for invalid in [
        r#"'<!DOCTYPE Point [<!ENTITY word "oops">]><Point>&word;<pos>1 2</pos></Point>'^^geo:gmlLiteral"#,
        r#"'<Point>&unknown;<pos>1 2</pos></Point>'^^geo:gmlLiteral"#,
        r#"'<MultiPoint><pointMembers><Point>&unknown;<pos>1 2</pos></Point></pointMembers></MultiPoint>'^^geo:gmlLiteral"#,
        r#"'<Point><pos>1 &unknown; 2</pos></Point>'^^geo:gmlLiteral"#,
        r#"'<!DOCTYPE Point [<!ENTITY ws "x"><!ENTITY ws " ">]><Point>&ws;<pos>1 2</pos></Point>'^^geo:gmlLiteral"#,
    ] {
        assert_sf_equals(r#""POINT(1 2)"^^geo:wktLiteral"#, invalid, None);
    }
}

#[test]
fn sf_equals_skips_entity_references_in_populated_gml_metadata_attributes() {
    assert_sf_equals(
        r#""POINT(1 2)"^^geo:wktLiteral"#,
        r#"'<!DOCTYPE gml:Point [<!ENTITY pointId "site1">]><gml:Point xmlns:gml="http://www.opengis.net/gml" gml:id="&pointId;"><gml:pos>1 2</gml:pos></gml:Point>'^^geo:gmlLiteral"#,
        Some(true),
    );
}

#[test]
fn sf_equals_rejects_count_on_empty_gml_position_lists() {
    for invalid in [
        r#"'<gml:Point><gml:posList srsDimension="2" count="2"/></gml:Point>'^^geo:gmlLiteral"#,
        r#"'<gml:LineString><gml:posList srsDimension="2" count="0"/></gml:LineString>'^^geo:gmlLiteral"#,
    ] {
        assert_sf_equals(EMPTY_GML, invalid, None);
    }
    assert_sf_equals(
        r#""POINT(1 2)"^^geo:wktLiteral"#,
        r#"'<gml:Point><gml:posList srsDimension="2" count="1">1<!-- comment --> 2</gml:posList></gml:Point>'^^geo:gmlLiteral"#,
        Some(true),
    );
    assert_sf_equals(
        EMPTY_GML,
        r#"'<gml:Point><gml:posList xmlns:count="urn:example"/></gml:Point>'^^geo:gmlLiteral"#,
        Some(true),
    );
}

#[test]
fn sf_equals_empty_gml_namespace_declaration_does_not_supply_crs() {
    let gml = r#"<LineString xmlns="http://www.opengis.net/gml" xmlns:srsName="urn:other"><posList/></LineString>"#;
    assert_eq!(parse_gml_literal(gml).unwrap().crs, sparq_geo::Crs::Crs84);
    assert_sf_equals(EMPTY_GML, &format!("'{gml}'^^geo:gmlLiteral"), Some(true));
}

#[test]
fn sf_equals_ignores_namespace_declarations_when_reading_gml_dimensions() {
    assert_sf_equals(
        r#""POINT(1 2)"^^geo:wktLiteral"#,
        r#"'<Point xmlns="http://www.opengis.net/gml" xmlns:srsDimension="3"><pos>1 2</pos></Point>'^^geo:gmlLiteral"#,
        Some(true),
    );
}

#[test]
fn sf_equals_empty_gml_validates_processing_instruction_targets() {
    for (target, expected) in [("1invalid", None), ("δοκιμή-1", Some(true))] {
        let gml = format!(
            "'<LineString xmlns=\"http://www.opengis.net/gml\"><posList><?{target}?></posList></LineString>'^^geo:gmlLiteral"
        );
        assert_sf_equals(EMPTY_GML, &gml, expected);
    }
}

#[test]
fn sf_equals_empty_gml_requires_a_doctype_without_unprocessed_defaults() {
    for doctype in [
        "<!DOCTYPE 1LineString>",
        "<!doctype LineString>",
        r#"<!DOCTYPE LineString [<!ATTLIST posList count CDATA "2">]>"#,
        r#"<!DOCTYPE LineString SYSTEM "urn:external">"#,
    ] {
        let gml = format!(
            "'{doctype}<LineString xmlns=\"http://www.opengis.net/gml\"><posList/></LineString>'^^geo:gmlLiteral"
        );
        assert_sf_equals(EMPTY_GML, &gml, None);
    }
    assert_sf_equals(
        EMPTY_GML,
        r#"'<!DOCTYPE LineString[<!ENTITY ws "&#x9; ">]><LineString xmlns="http://www.opengis.net/gml"><posList>&ws;</posList></LineString>'^^geo:gmlLiteral"#,
        Some(true),
    );
    assert_sf_equals(
        EMPTY_GML,
        r#"'\uFEFF<!DOCTYPE LineString><LineString xmlns="http://www.opengis.net/gml"><posList/></LineString>'^^geo:gmlLiteral"#,
        Some(true),
    );
}

#[test]
fn gml_aggregates_with_empty_members_round_trip_through_wkt() {
    for (aggregate, member, child, pos_list, empty_wkt, populated_wkt) in [
        (
            "MultiPoint",
            "pointMember",
            "Point",
            "0 1",
            "MULTIPOINT EMPTY",
            "MULTIPOINT((0 1))",
        ),
        (
            "MultiCurve",
            "curveMember",
            "LineString",
            "0 0 1 1",
            "MULTILINESTRING EMPTY",
            "MULTILINESTRING((0 0,1 1))",
        ),
    ] {
        let empty = format!("<gml:{child}><gml:posList/></gml:{child}>");
        let populated =
            format!("<gml:{child}><gml:posList>{pos_list}</gml:posList></gml:{child}>");
        for (mixed, expected) in [(false, empty_wkt), (true, populated_wkt)] {
            let populated = if mixed { populated.as_str() } else { "" };
            let single = if mixed {
                format!("<gml:{member}>{empty}</gml:{member}><gml:{member}>{populated}</gml:{member}>")
            } else {
                format!("<gml:{member}>{empty}</gml:{member}>")
            };
            let plural = format!("<gml:{member}s>{empty}{populated}</gml:{member}s>");
            for members in [single, plural] {
                let gml = format!("<gml:{aggregate}>{members}</gml:{aggregate}>");
                let geometry = parse_gml_literal(&gml).unwrap_or_else(|err| panic!("{gml}: {err}"));
                let metadata = geometry.metadata();
                assert_eq!(metadata.is_empty, !mixed, "{gml}");
                let wkt = metadata.has_serialization;
                assert_eq!(
                    parse_wkt_literal(&wkt).unwrap_or_else(|err| panic!("{gml} -> {wkt}: {err}")),
                    parse_wkt_literal(expected).unwrap(),
                    "{gml} -> {wkt}"
                );
                assert_sf_equals(
                    &format!("'{gml}'^^geo:gmlLiteral"),
                    &format!("'{wkt}'^^geo:wktLiteral"),
                    Some(true),
                );
            }
        }
    }
}

#[test]
fn sf_equals_rejects_extra_children_in_singular_gml_members() {
    for invalid in [
        r#"'<MultiPoint xmlns="http://www.opengis.net/gml"><pointMember><Point><posList/></Point><Point><pos>1 2</pos></Point></pointMember></MultiPoint>'^^geo:gmlLiteral"#,
        r#"'<MultiCurve xmlns="http://www.opengis.net/gml"><curveMember><LineString><posList/></LineString><LineString><posList>0 0 1 1</posList></LineString></curveMember></MultiCurve>'^^geo:gmlLiteral"#,
        r#"'<MultiGeometry xmlns="http://www.opengis.net/gml"><geometryMember/></MultiGeometry>'^^geo:gmlLiteral"#,
        r#"'<MultiGeometry xmlns="http://www.opengis.net/gml"><geometryMember><Point><posList/></Point><LineString><posList/></LineString></geometryMember></MultiGeometry>'^^geo:gmlLiteral"#,
    ] {
        assert_sf_equals(r#""GEOMETRYCOLLECTION EMPTY"^^geo:wktLiteral"#, invalid, None);
    }
}

#[test]
fn sf_equals_rejects_character_data_and_unexpected_children_in_gml_members() {
    for invalid in [
        r#"'<MultiCurve xmlns="http://www.opengis.net/gml"><curveMembers>0 0 1 1<LineString><posList/></LineString></curveMembers></MultiCurve>'^^geo:gmlLiteral"#,
        r#"'<MultiPoint xmlns="http://www.opengis.net/gml"><pointMember><![CDATA[1 2]]><Point><posList/></Point></pointMember></MultiPoint>'^^geo:gmlLiteral"#,
        r#"'<MultiPoint xmlns="http://www.opengis.net/gml"><pointMembers><Point><posList/></Point><LineString><pos>1 2</pos></LineString></pointMembers></MultiPoint>'^^geo:gmlLiteral"#,
    ] {
        assert_sf_equals(r#""GEOMETRYCOLLECTION EMPTY"^^geo:wktLiteral"#, invalid, None);
    }
}

#[test]
fn sf_equals_multicurve_with_an_empty_member_using_a_different_dimension() {
    let empty =
        r#"<curveMember><LineString><posList srsDimension="3"/></LineString></curveMember>"#;
    for sibling in ["", empty] {
        let gml = format!(
            r#"'<MultiCurve xmlns="http://www.opengis.net/gml" srsDimension="2">{sibling}<curveMember><LineString><posList>0 0 1 1 2 2</posList></LineString></curveMember></MultiCurve>'^^geo:gmlLiteral"#,
        );
        assert_sf_equals(
            r#""LINESTRING(0 0,1 1,2 2)"^^geo:wktLiteral"#,
            &gml,
            Some(true),
        );
    }
}

#[test]
fn sf_equals_multipoint_with_an_empty_member_using_a_different_dimension() {
    let empty = r#"<pointMember><Point srsDimension="3"><posList/></Point></pointMember>"#;
    for sibling in ["", empty] {
        let gml = format!(
            r#"'<MultiPoint xmlns="http://www.opengis.net/gml" srsDimension="2">{sibling}<pointMember><Point><pos>1 2</pos></Point></pointMember></MultiPoint>'^^geo:gmlLiteral"#,
        );
        assert_sf_equals(r#""POINT(1 2)"^^geo:wktLiteral"#, &gml, Some(true));
    }
}

#[test]
fn sf_equals_empty_geometries_across_serializations() {
    assert_sf_equals(
        r#""GEOMETRYCOLLECTION EMPTY"^^geo:wktLiteral"#,
        EMPTY_GML_POINT,
        Some(true),
    );
    assert_sf_equals(
        r#""POINT EMPTY"^^geo:wktLiteral"#,
        EMPTY_GML_LINE,
        Some(true),
    );
    assert_sf_equals(
        EMPTY_WKT,
        r#"'<gml:MultiGeometry/>'^^geo:gmlLiteral"#,
        Some(true),
    );
}

#[test]
fn sf_equals_rejects_malformed_or_incompatible_empty_operands() {
    for invalid in [
        r#""<http://www.opengis.net/def/crs/OGC/1.3/CRS84>"^^geo:wktLiteral"#,
        r#"'<gml:Point/>'^^geo:gmlLiteral"#,
        r#"'<gml:LineString><gml:posList>1 2</gml:posList></gml:LineString>'^^geo:gmlLiteral"#,
        r#"'<gml:LineString><gml:posList>bad</gml:posList></gml:LineString>'^^geo:gmlLiteral"#,
        r#"'<gml:Point>1 2<gml:posList/></gml:Point>'^^geo:gmlLiteral"#,
        r#"'<gml:Point><gml:posList><gml:pos>1 2</gml:pos></gml:posList></gml:Point>'^^geo:gmlLiteral"#,
        r#"'<gml:Point><gml:posList><![CDATA[1 2]]></gml:posList></gml:Point>'^^geo:gmlLiteral"#,
        r#"'<gml:Point><gml:posList>&#49; &#50;</gml:posList></gml:Point>'^^geo:gmlLiteral"#,
        r#"'<gml:Point><gml:posList><![CDATA[&#32;]]></gml:posList></gml:Point>'^^geo:gmlLiteral"#,
        r#"'<gml:Point><gml:posList><![CDATA[1 2]]>&#32;</gml:posList></gml:Point>'^^geo:gmlLiteral"#,
        r#"'<gml:Point><gml:posList>&unknown;</gml:posList></gml:Point>'^^geo:gmlLiteral"#,
        r#"'<gml:MultiPoint>&unknown;</gml:MultiPoint>'^^geo:gmlLiteral"#,
        r#"'<gml:MultiGeometry><gml:geometryMembers>&unknown;</gml:geometryMembers></gml:MultiGeometry>'^^geo:gmlLiteral"#,
        r#"'<gml:Point><gml:posList>&amp;</gml:posList></gml:Point>'^^geo:gmlLiteral"#,
        r#"'<gml:Point srsName="EPSG:3857"><gml:posList/></gml:Point>'^^geo:gmlLiteral"#,
    ] {
        assert_sf_equals(EMPTY_GML, invalid, None);
    }
}

#[test]
fn polygon_boundary_has_the_same_wkt_for_wkt_and_gml_inputs() {
    let graph = Graph::load_str(
        r#"
        @prefix ex: <http://ex/> .
        @prefix geo: <http://www.opengis.net/ont/geosparql#> .
        ex:area geo:asWKT "<http://www.opengis.net/def/crs/EPSG/0/4326> POLYGON((2 5,2 7,4 7,2 5))"^^geo:wktLiteral ;
                geo:asGML "<gml:Polygon xmlns:gml='http://www.opengis.net/gml/3.2' srsName='EPSG:4326'><gml:exterior><gml:LinearRing><gml:posList>2 5 2 7 4 7 2 5</gml:posList></gml:LinearRing></gml:exterior></gml:Polygon>"^^geo:gmlLiteral .
        "#,
        "turtle",
    )
    .unwrap();
    let result = query_with_functions(
        &graph,
        &format!(
            "{PREFIXES} PREFIX geo: <http://www.opengis.net/ont/geosparql#> \
             SELECT (geof:boundary(?wkt) AS ?a) (geof:boundary(?gml) AS ?b) WHERE {{ \
               ex:area geo:asWKT ?wkt ; geo:asGML ?gml . \
             }}"
        ),
        &geof_registry(),
    )
    .unwrap();
    let expected = r#""<http://www.opengis.net/def/crs/EPSG/0/4326> LINESTRING(2 5,2 7,4 7,2 5)"^^<http://www.opengis.net/ont/geosparql#wktLiteral>"#;
    assert_eq!(names(&result, 0), [expected]);
    assert_eq!(names(&result, 1), [expected]);
}

#[test]
fn filter_distance() {
    // Cities within 400 km of London: Paris (≈343.6 km), not Lyon (≈750 km).
    let r = query_with_functions(
        &cities(),
        &format!(
            "{PREFIXES} SELECT ?city WHERE {{ \
               ex:london ex:loc ?here . ?city ex:loc ?there . \
               FILTER(?city != ex:london && geof:distance(?here, ?there, uom:kilometre) < 400) \
             }}"
        ),
        &geof_registry(),
    )
    .unwrap();
    assert_eq!(names(&r, 0), vec!["<http://ex/paris>"]);
}

#[test]
fn bind_distance_value() {
    let r = query_with_functions(
        &cities(),
        &format!(
            "{PREFIXES} SELECT ?km WHERE {{ \
               ex:london ex:loc ?a . ex:paris ex:loc ?b . \
               BIND(geof:distance(?a, ?b, uom:kilometre) AS ?km) \
             }}"
        ),
        &geof_registry(),
    )
    .unwrap();
    assert_eq!(r.len(), 1);
    let term = r.rows[0][0].as_ref().expect("?km must be bound").to_string();
    let km: f64 = term
        .strip_prefix('"')
        .and_then(|s| s.split('"').next())
        .unwrap()
        .parse()
        .unwrap();
    assert!((km - 343.6).abs() < 1.0, "London–Paris ≈ 343.6 km, got {km}");
    assert!(term.ends_with("^^<http://www.w3.org/2001/XMLSchema#double>"), "got {term}");
}

#[test]
fn metric_measurements_and_centroid_through_sparql() {
    // sq-lsp7k.18: exercise custom-function dispatch, numeric RDF
    // typing, and geometry-result re-entry through the real SPARQL evaluator.
    let r = query_with_functions(
        &cities(),
        &format!(
            "{PREFIXES} SELECT ?area ?length ?perimeter ?centroid WHERE {{ \
               ex:france ex:area ?g . \
               BIND(geof:metricArea(?g) AS ?area) \
               BIND(geof:metricLength(?g) AS ?length) \
               BIND(geof:metricPerimeter(?g) AS ?perimeter) \
               BIND(geof:centroid(?g) AS ?centroid) \
             }}"
        ),
        &geof_registry(),
    )
    .unwrap();
    assert_eq!(r.len(), 1);

    let values = names(&r, 0)
        .into_iter()
        .chain(names(&r, 1))
        .chain(names(&r, 2))
        .collect::<Vec<_>>();
    let numeric = values
        .iter()
        .map(|term| {
            assert!(term.ends_with("^^<http://www.w3.org/2001/XMLSchema#double>"));
            term.strip_prefix('"')
                .and_then(|value| value.split('"').next())
                .unwrap()
                .parse::<f64>()
                .unwrap()
        })
        .collect::<Vec<_>>();
    assert!(numeric.iter().all(|value| *value > 0.0));
    assert_eq!(numeric[1], numeric[2]);

    let centroid = names(&r, 3).pop().unwrap();
    assert!(centroid.contains("POINT"), "got {centroid}");
    assert!(centroid.ends_with(
        "^^<http://www.opengis.net/ont/geosparql#wktLiteral>"
    ));
}

#[test]
fn spatial_join_sf_within() {
    // Which city lies within which area — a real spatial join (FILTER over the
    // cross product of 3 points x 2 polygons).
    let r = query_with_functions(
        &cities(),
        &format!(
            "{PREFIXES} SELECT ?city ?region WHERE {{ \
               ?city ex:loc ?pt . ?region ex:area ?poly . \
               FILTER(geof:sfWithin(?pt, ?poly)) \
             }} ORDER BY ?city"
        ),
        &geof_registry(),
    )
    .unwrap();
    assert_eq!(
        r.rows
            .iter()
            .map(|row| (row[0].as_ref().unwrap().to_string(), row[1].as_ref().unwrap().to_string()))
            .collect::<Vec<_>>(),
        vec![
            ("<http://ex/london>".to_string(), "<http://ex/uk>".to_string()),
            ("<http://ex/lyon>".to_string(), "<http://ex/france>".to_string()),
            ("<http://ex/paris>".to_string(), "<http://ex/france>".to_string()),
        ]
    );
}

#[test]
fn unary_geometry_function_roundtrips_through_relations() {
    // geof:envelope returns a geo:wktLiteral that feeds straight back into
    // another geof: function within the same expression.
    let r = query_with_functions(
        &cities(),
        &format!(
            "{PREFIXES} SELECT ?region WHERE {{ \
               ?region ex:area ?poly . ex:paris ex:loc ?pt . \
               FILTER(geof:sfContains(geof:envelope(?poly), ?pt)) \
             }}"
        ),
        &geof_registry(),
    )
    .unwrap();
    assert_eq!(names(&r, 0), vec!["<http://ex/france>"]);
}

#[test]
fn simplify_through_sparql_drops_the_midpoint() {
    // sq-lsp7k.23: witness the real custom-function dispatch, numeric
    // tolerance parsing, and geometry-literal result type.
    let graph = Graph::load_str(
        r#"@prefix geo: <http://www.opengis.net/ont/geosparql#> .
           <http://ex/line> <http://ex/loc> "LINESTRING(0 0,1 0.1,2 0)"^^geo:wktLiteral ."#,
        "turtle",
    )
    .unwrap();
    let result = query_with_functions(
        &graph,
        &format!(
            "{PREFIXES} SELECT ?simplified WHERE {{ \
               ex:line ex:loc ?line . \
               BIND(geof:simplify(?line, 0.2) AS ?simplified) \
             }}"
        ),
        &geof_registry(),
    )
    .unwrap();

    assert_eq!(
        names(&result, 0),
        vec![
            "\"LINESTRING(0 0,2 0)\"^^<http://www.opengis.net/ont/geosparql#wktLiteral>"
                .to_string()
        ]
    );
}

#[test]
fn select_expression_boolean() {
    let r = query_with_functions(
        &cities(),
        &format!(
            "{PREFIXES} SELECT (geof:sfDisjoint(?a, ?b) AS ?d) WHERE {{ \
               ex:uk ex:area ?a . ex:france ex:area ?b . \
             }}"
        ),
        &geof_registry(),
    )
    .unwrap();
    assert_eq!(
        names(&r, 0),
        vec!["\"false\"^^<http://www.w3.org/2001/XMLSchema#boolean>"] // the boxes overlap near Calais
    );
}

#[test]
fn geo_errors_are_expression_errors_not_query_errors() {
    let g = Graph::load_str(
        r#"
        @prefix geo: <http://www.opengis.net/ont/geosparql#> .
        @prefix ex:  <http://ex/> .
        ex:good ex:loc "POINT(0 0)"^^geo:wktLiteral .
        ex:bad  ex:loc "POINT(not wkt)"^^geo:wktLiteral .
        ex:str  ex:loc "POINT(1 1)" .
        "#,
        "turtle",
    )
    .unwrap();
    // A malformed wktLiteral / plain-string geometry errors PER ROW: the BIND
    // leaves ?e unbound, the query succeeds, the good row still computes.
    let r = query_with_functions(
        &g,
        &format!("{PREFIXES} SELECT ?s ?e WHERE {{ ?s ex:loc ?g . BIND(geof:envelope(?g) AS ?e) }} ORDER BY ?s"),
        &geof_registry(),
    )
    .unwrap();
    assert_eq!(r.len(), 3);
    let bound: Vec<bool> = r.rows.iter().map(|row| row[1].is_some()).collect();
    assert_eq!(bound, vec![false, true, false]); // ex:bad, ex:good, ex:str
    // In a FILTER the same error just drops the row.
    let r = query_with_functions(
        &g,
        &format!(
            "{PREFIXES} SELECT ?s WHERE {{ ?s ex:loc ?g . \
               FILTER(geof:sfIntersects(?g, ?g)) }}"
        ),
        &geof_registry(),
    )
    .unwrap();
    assert_eq!(names(&r, 0), vec!["<http://ex/good>"]);
}

/// Evaluates one binary `geof:` relation through REAL SPARQL on a two-triple
/// graph: `SELECT (geof:<name>(?ga, ?gb) AS ?r)`.
fn eval_relation(name: &str, a: &str, b: &str) -> bool {
    let g = Graph::load_str(
        &format!(
            r#"<http://x/a> <http://x/g> "{a}"^^<http://www.opengis.net/ont/geosparql#wktLiteral> .
               <http://x/b> <http://x/g> "{b}"^^<http://www.opengis.net/ont/geosparql#wktLiteral> ."#
        ),
        "ntriples",
    )
    .unwrap();
    let r = query_with_functions(
        &g,
        &format!(
            "{PREFIXES} SELECT (geof:{name}(?ga, ?gb) AS ?r) WHERE {{ \
               <http://x/a> <http://x/g> ?ga . <http://x/b> <http://x/g> ?gb }}"
        ),
        &geof_registry(),
    )
    .unwrap();
    assert_eq!(r.len(), 1);
    match r.rows[0][0].as_ref().expect("?r must be bound").to_string().as_str() {
        "\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>" => true,
        "\"false\"^^<http://www.w3.org/2001/XMLSchema#boolean>" => false,
        other => panic!("geof:{name} returned {other}"),
    }
}

#[test]
fn egenhofer_family_through_sparql() {
    const SMALL: &str = "POLYGON((1 1, 2 1, 2 2, 1 2, 1 1))"; // strictly inside BIG
    const TANGENT: &str = "POLYGON((0 0, 1 0, 1 1, 0 1, 0 0))"; // inside BIG, shares boundary
    const BIG: &str = "POLYGON((0 0, 4 0, 4 4, 0 4, 0 0))";
    const ADJACENT: &str = "POLYGON((4 0, 6 0, 6 2, 4 2, 4 0))"; // shares an edge with BIG
    const FAR: &str = "POLYGON((9 9, 10 9, 10 10, 9 10, 9 9))";
    const OVERLAP: &str = "POLYGON((3 3, 6 3, 6 6, 3 6, 3 3))"; // overlaps BIG

    // (name, a, b, expected)
    for (name, a, b, want) in [
        ("ehEquals", BIG, BIG, true),
        ("ehEquals", BIG, SMALL, false),
        ("ehDisjoint", BIG, FAR, true),
        ("ehDisjoint", BIG, OVERLAP, false),
        ("ehMeet", BIG, ADJACENT, true),
        ("ehMeet", BIG, OVERLAP, false),
        ("ehOverlap", BIG, OVERLAP, true),
        ("ehOverlap", BIG, ADJACENT, false),
        ("ehInside", SMALL, BIG, true),
        ("ehInside", TANGENT, BIG, false), // tangential: coveredBy, not inside
        ("ehContains", BIG, SMALL, true),
        ("ehContains", BIG, TANGENT, false),
        ("ehCoveredBy", TANGENT, BIG, true),
        ("ehCoveredBy", SMALL, BIG, false), // strict containment is inside, not coveredBy
        ("ehCovers", BIG, TANGENT, true),
        ("ehCovers", BIG, SMALL, false),
    ] {
        assert_eq!(eval_relation(name, a, b), want, "geof:{name}({a}, {b})");
    }
}

#[test]
fn rcc8_family_through_sparql() {
    const SMALL: &str = "POLYGON((1 1, 2 1, 2 2, 1 2, 1 1))";
    const TANGENT: &str = "POLYGON((0 0, 1 0, 1 1, 0 1, 0 0))";
    const BIG: &str = "POLYGON((0 0, 4 0, 4 4, 0 4, 0 0))";
    const ADJACENT: &str = "POLYGON((4 0, 6 0, 6 2, 4 2, 4 0))";
    const FAR: &str = "POLYGON((9 9, 10 9, 10 10, 9 10, 9 9))";
    const OVERLAP: &str = "POLYGON((3 3, 6 3, 6 6, 3 6, 3 3))";
    const LINE: &str = "LINESTRING(5 5, 6 6)";

    for (name, a, b, want) in [
        ("rcc8eq", BIG, BIG, true),
        ("rcc8eq", BIG, SMALL, false),
        ("rcc8dc", BIG, FAR, true),
        ("rcc8dc", BIG, ADJACENT, false), // touching is ec, not dc
        ("rcc8dc", BIG, LINE, false),
        ("rcc8dc", LINE, BIG, false),
        ("rcc8eq", LINE, LINE, false),
        ("rcc8ec", BIG, ADJACENT, true),
        ("rcc8ec", BIG, OVERLAP, false),
        ("rcc8po", BIG, OVERLAP, true),
        ("rcc8po", BIG, SMALL, false),
        ("rcc8ntpp", SMALL, BIG, true),
        ("rcc8ntpp", TANGENT, BIG, false),
        ("rcc8ntppi", BIG, SMALL, true),
        ("rcc8ntppi", BIG, TANGENT, false),
        ("rcc8tpp", TANGENT, BIG, true),
        ("rcc8tpp", SMALL, BIG, false),
        ("rcc8tppi", BIG, TANGENT, true),
        ("rcc8tppi", BIG, SMALL, false),
    ] {
        assert_eq!(eval_relation(name, a, b), want, "geof:{name}({a}, {b})");
    }
}

#[test]
fn relate_generic_de9im_through_sparql() {
    // Generic DE-9IM: the "within" pattern for a point in a polygon.
    let r = query_with_functions(
        &cities(),
        &format!(
            "{PREFIXES} SELECT ?city WHERE {{ \
               ?city ex:loc ?pt . ex:uk ex:area ?poly . \
               FILTER(geof:relate(?pt, ?poly, \"T*F**F***\")) \
             }}"
        ),
        &geof_registry(),
    )
    .unwrap();
    assert_eq!(names(&r, 0), vec!["<http://ex/london>"]);
    // A malformed pattern is an expression error (row dropped), not a hard error.
    let r = query_with_functions(
        &cities(),
        &format!(
            "{PREFIXES} SELECT ?city WHERE {{ \
               ?city ex:loc ?pt . ex:uk ex:area ?poly . \
               FILTER(geof:relate(?pt, ?poly, \"BOGUS\")) \
             }}"
        ),
        &geof_registry(),
    )
    .unwrap();
    assert_eq!(r.len(), 0);
}

#[test]
fn get_srid_through_sparql() {
    let g = Graph::load_str(
        r#"
        @prefix geo: <http://www.opengis.net/ont/geosparql#> .
        @prefix ex:  <http://ex/> .
        ex:default ex:loc "POINT(0 0)"^^geo:wktLiteral .
        ex:bng ex:loc "<http://www.opengis.net/def/crs/EPSG/0/27700> POINT(530000 180000)"^^geo:wktLiteral .
        "#,
        "turtle",
    )
    .unwrap();
    // Select entities whose geometry is in the DEFAULT CRS (CRS84).
    let r = query_with_functions(
        &g,
        &format!(
            "{PREFIXES} SELECT ?s ?srid WHERE {{ \
               ?s ex:loc ?g . BIND(geof:getSRID(?g) AS ?srid) \
             }} ORDER BY ?s"
        ),
        &geof_registry(),
    )
    .unwrap();
    assert_eq!(
        names(&r, 1),
        vec![
            "\"http://www.opengis.net/def/crs/EPSG/0/27700\"^^<http://www.w3.org/2001/XMLSchema#anyURI>",
            "\"http://www.opengis.net/def/crs/OGC/1.3/CRS84\"^^<http://www.w3.org/2001/XMLSchema#anyURI>",
        ]
    );
}

#[test]
fn set_operations_through_sparql() {
    // intersection / union / difference / symDifference of the UK and France
    // boxes, each fed back into geof: relations within the same query.
    let q = |expr: &str| {
        query_with_functions(
            &cities(),
            &format!(
                "{PREFIXES} SELECT (geof:sfContains({expr}, ?pt) AS ?r) WHERE {{ \
                   ex:uk ex:area ?a . ex:france ex:area ?b . ex:london ex:loc ?pt }}"
            ),
            &geof_registry(),
        )
        .unwrap()
    };
    // London is in uk minus france, in the union, not in the overlap strip, and
    // in the symmetric difference.
    assert_eq!(names(&q("geof:difference(?a, ?b)"), 0)[0], "\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>");
    assert_eq!(names(&q("geof:union(?a, ?b)"), 0)[0], "\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>");
    assert_eq!(names(&q("geof:intersection(?a, ?b)"), 0)[0], "\"false\"^^<http://www.w3.org/2001/XMLSchema#boolean>");
    assert_eq!(names(&q("geof:symDifference(?a, ?b)"), 0)[0], "\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>");

    // Mixed-dimension union (point ∪ polygon) now yields a GEOMETRYCOLLECTION
    // that CONTAINS the point — so every city's loc is contained in its union
    // with the UK box.
    let r = query_with_functions(
        &cities(),
        &format!(
            "{PREFIXES} SELECT ?s WHERE {{ ?s ex:loc ?pt . ex:uk ex:area ?a . \
               FILTER(geof:sfIntersects(geof:union(?pt, ?a), ?pt)) }}"
        ),
        &geof_registry(),
    )
    .unwrap();
    assert_eq!(r.len(), 3);

    // …but a GENUINELY-unsupported combo (1-D set subtraction) is still a
    // per-row expression error, not a hard query failure: the FILTER errors on
    // every row, so the result is empty (zero rows), query still Ok.
    let r = query_with_functions(
        &cities(),
        &format!(
            "{PREFIXES} SELECT ?s WHERE {{ ?s ex:loc ?pt . \
               BIND(\"LINESTRING(0 0, 2 0)\"^^<http://www.opengis.net/ont/geosparql#wktLiteral> AS ?l1) \
               BIND(\"LINESTRING(1 0, 3 0)\"^^<http://www.opengis.net/ont/geosparql#wktLiteral> AS ?l2) \
               FILTER(geof:sfIntersects(geof:difference(?l1, ?l2), ?pt)) }}"
        ),
        &geof_registry(),
    )
    .unwrap();
    assert_eq!(r.len(), 0);
}

#[test]
fn buffer_through_sparql() {
    // Cities within a 400 km buffer around London: Paris (≈343.6 km), not Lyon.
    let r = query_with_functions(
        &cities(),
        &format!(
            "{PREFIXES} SELECT ?city WHERE {{ \
               ex:london ex:loc ?here . ?city ex:loc ?there . \
               FILTER(?city != ex:london && \
                      geof:sfWithin(?there, geof:buffer(?here, 400, uom:kilometre))) \
             }}"
        ),
        &geof_registry(),
    )
    .unwrap();
    assert_eq!(names(&r, 0), vec!["<http://ex/paris>"]);
}

#[test]
fn unregistered_geof_iri_stays_a_hard_error() {
    // geof:gmlToWkt does not exist (gmlLiteral is not supported): it is NOT in
    // the registry, so the engine raises the same hard error as for any unknown
    // function IRI.
    let err = query_with_functions(
        &cities(),
        &format!("{PREFIXES} SELECT ?s WHERE {{ ?s ex:loc ?g . FILTER(geof:gmlToWkt(?g) = ?g) }}"),
        &geof_registry(),
    )
    .map(|r| r.len())
    .unwrap_err();
    assert!(err.contains("unsupported SPARQL function"), "got: {err}");
}

#[test]
fn constant_polygon_filter_cold_and_warm_runs_agree() {
    // sq-lkrgi: the Geographica large-constant selection shape — one
    // constant POLYGON literal in the FILTER, evaluated against every row. The
    // registry now serves the constant from a per-thread parsed-geometry cache
    // after the first row; a cold run and a warm re-run (same thread, cache
    // already populated) must return identical rows, and both must match the
    // hand-derived answer.
    let g = cities();
    let q = format!(
        "{PREFIXES} SELECT ?city WHERE {{ \
           ?city ex:loc ?there . \
           FILTER(geof:sfWithin(?there, \
             \"POLYGON((-1 42.5, 7 42.5, 7 51, -1 51, -1 42.5))\"^^<http://www.opengis.net/ont/geosparql#wktLiteral>)) \
         }} ORDER BY ?city"
    );
    let reg = geof_registry();
    let cold = query_with_functions(&g, &q, &reg).unwrap();
    let warm = query_with_functions(&g, &q, &reg).unwrap();
    let expected = vec!["<http://ex/lyon>".to_string(), "<http://ex/paris>".to_string()];
    assert_eq!(names(&cold, 0), expected);
    assert_eq!(names(&warm, 0), expected, "warm (cached) run must equal the cold run");
}

#[test]
#[cfg(feature = "geof_accessors")]
fn geof_accessor_functions_through_sparql() {
    // sq-lsp7k: the GeoSPARQL 1.1 non-topological accessors
    // (opt-in `geof_accessors` feature) dispatch through real SPARQL BIND —
    // integer/boolean/anyURI result typing included.
    let r = query_with_functions(
        &cities(),
        &format!(
            "{PREFIXES} SELECT ?d ?cd ?sd ?simple ?ty WHERE {{ \
               ex:uk ex:area ?g . \
               BIND(geof:dimension(?g) AS ?d) \
               BIND(geof:coordinateDimension(?g) AS ?cd) \
               BIND(geof:spatialDimension(?g) AS ?sd) \
               BIND(geof:isSimple(?g) AS ?simple) \
               BIND(geof:geometryType(?g) AS ?ty) \
             }}"
        ),
        &geof_registry(),
    )
    .unwrap();
    assert_eq!(r.len(), 1);
    let int = |v: &str| vec![format!("\"{v}\"^^<http://www.w3.org/2001/XMLSchema#integer>")];
    assert_eq!(names(&r, 0), int("2"), "geof:dimension(polygon)");
    assert_eq!(names(&r, 1), int("2"), "geof:coordinateDimension");
    assert_eq!(names(&r, 2), int("2"), "geof:spatialDimension");
    assert_eq!(
        names(&r, 3),
        vec!["\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>".to_string()]
    );
    assert_eq!(
        names(&r, 4),
        vec![
            "\"http://www.opengis.net/ont/sf#Polygon\"^^<http://www.w3.org/2001/XMLSchema#anyURI>"
                .to_string()
        ]
    );
}

#[test]
#[cfg(feature = "geof_accessors")]
fn geof_accessor_empty_geometry_is_a_per_row_expression_error() {
    // sq-lsp7k: an accessor with NO defined value (the empty
    // geometry's dimension) is a per-row expression error — the row is
    // FILTERed out / left unbound, never a fabricated integer and never a
    // hard query error.
    let graph = Graph::load_str(
        r#"@prefix geo: <http://www.opengis.net/ont/geosparql#> .
           <http://ex/somewhere> <http://ex/loc> "POINT(1 2)"^^geo:wktLiteral .
           <http://ex/nowhere>   <http://ex/loc> "POINT EMPTY"^^geo:wktLiteral .
           <http://ex/emptyLine> <http://ex/loc> "LINESTRING EMPTY"^^geo:wktLiteral .
           <http://ex/emptyGml>  <http://ex/loc> "<gml:LineString><gml:posList/></gml:LineString>"^^geo:gmlLiteral ."#,
        "turtle",
    )
    .unwrap();
    let r = query_with_functions(
        &graph,
        &format!(
            "{PREFIXES} SELECT ?s WHERE {{ \
               ?s ex:loc ?g . FILTER(geof:dimension(?g) >= 0) \
             }}"
        ),
        &geof_registry(),
    )
    .unwrap();
    assert_eq!(names(&r, 0), vec!["<http://ex/somewhere>"]);
}

#[test]
fn a_string_is_no_geometry_even_if_it_reads_like_one() {
    let registry = geof_registry();
    let function = |name: &str| {
        let iri = format!("http://www.opengis.net/def/function/geosparql/{name}");
        registry.get(&iri).unwrap_or_else(|| panic!("{name}"))
    };
    let wkt = "POLYGON((0 0,1 0,1 1,0 0))";
    let gml = "<gml:Point xmlns:gml=\"http://www.opengis.net/gml/3.2\"><gml:pos>1 1</gml:pos></gml:Point>";
    for (text, datatype) in [(wkt, "wktLiteral"), (gml, "gmlLiteral")] {
        let iri = format!("http://www.opengis.net/ont/geosparql#{datatype}");
        let typed = Literal::new_typed_literal(text, oxrdf::NamedNode::new_unchecked(iri));
        let (typed, plain) = (Term::from(typed), Term::from(Literal::from(text)));
        for name in ["envelope", "sfIntersects"] {
            let f = function(name);
            let args = |t: &Term| vec![t.clone(); if name == "envelope" { 1 } else { 2 }];
            assert!(f(&args(&typed)).is_ok(), "{name} {datatype}");
            assert!(f(&args(&plain)).is_err(), "{name} {datatype}");
        }
    }
}
