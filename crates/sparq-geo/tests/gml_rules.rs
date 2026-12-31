//! Single rules of the GML reader: names of coordinate systems, text that must not be there,
//! and the exact vertices of arcs. Most of them were found by planting faults (#2625).

use geo_types::{Coord, Geometry, LineString, MultiPoint, Point};
use sparq_geo::gml::{parse_gml_for_drawing, ARC_STEP_DEG};
use sparq_geo::{parse_gml_literal, Crs, GeoError, GeoGeometry};

/// The vertices of an arc, from the angle `from` over `sweep` degrees.
fn arc([x, y]: [f64; 2], radius: f64, from: f64, sweep: f64) -> Vec<Coord<f64>> {
    let steps = (sweep.abs() / ARC_STEP_DEG).ceil() as usize;
    let angle = |k: usize| (from + sweep * k as f64 / steps as f64).to_radians();
    (0..=steps)
        .map(|k| Coord { x: x + radius * angle(k).cos(), y: y + radius * angle(k).sin() })
        .collect()
}

fn pos_list(points: &[Coord<f64>]) -> String {
    let pairs: Vec<String> = points.iter().map(|c| format!("{} {}", c.x, c.y)).collect();
    format!("<posList>{}</posList>", pairs.join(" "))
}

/// The vertices of a curve with these segments.
fn curve(segments: &str) -> Result<Vec<Coord<f64>>, GeoError> {
    let gml = format!("<Curve><segments>{segments}</segments></Curve>");
    match parse_gml_literal(&gml)?.geometry {
        Geometry::LineString(line) => Ok(line.0),
        other => panic!("{other:?}"),
    }
}

fn assert_vertices(found: &[Coord<f64>], expected: &[Coord<f64>]) {
    assert_eq!(found.len(), expected.len(), "{found:?}\n{expected:?}");
    for (a, b) in found.iter().zip(expected) {
        assert!((a.x - b.x).hypot(a.y - b.y) < 1e-9, "{a:?} is not {b:?}");
    }
}

/// `10 20` in the coordinate system with this name.
fn point_in(name: &str, read: fn(&str) -> Result<GeoGeometry, GeoError>) -> (Crs, [f64; 2]) {
    let point = read(&format!(r#"<Point srsName="{name}"><pos>10 20</pos></Point>"#)).unwrap();
    let Geometry::Point(p) = point.geometry else { panic!("{name}") };
    (point.crs, p.into())
}

const LONG_LAT: [f64; 2] = [10.0, 20.0];
const LAT_LONG: [f64; 2] = [20.0, 10.0];

#[test]
fn names_of_coordinate_systems_in_queries() {
    let crs = |name| point_in(name, parse_gml_literal);
    for name in [
        "CRS84",
        "OGC:CRS84",
        "urn:ogc:def:crs:OGC:1.3:CRS84",
        "http://www.opengis.net/def/crs/OGC/1.3/CRS84",
    ] {
        assert_eq!(crs(name), (Crs::Crs84, LONG_LAT), "{name}");
    }
    for name in [
        "EPSG:4326",
        "urn:ogc:def:crs:EPSG::4326",
        "http://www.opengis.net/def/crs/EPSG/0/4326",
        "http://www.opengis.net/def/crs/EPSG/9.8.15/4326",
    ] {
        assert_eq!(crs(name), (Crs::Epsg4326, LAT_LONG), "{name}");
    }
    assert_eq!(crs("EPSG:14326").0, Crs::Other("EPSG:14326".into()));
}

#[test]
fn names_of_coordinate_systems_on_a_map() {
    let crs = |name| point_in(name, parse_gml_for_drawing);
    for name in [
        "CRS84",
        "OGC:CRS84",
        "urn:ogc:def:crs:OGC::CRS84",
        "urn:ogc:def:crs:OGC:1.3:CRS84",
        "http://www.opengis.net/gml/srs/epsg.xml#4326",
    ] {
        assert_eq!(crs(name), (Crs::Crs84, LONG_LAT), "{name}");
    }
    for name in ["EPSG:4326", "urn:ogc:def:crs:EPSG::4326"] {
        assert_eq!(crs(name), (Crs::Epsg4326, LAT_LONG), "{name}");
    }
    for name in ["EPSG:25832", "http://www.opengis.net/gml/srs/epsg.xml#25832"] {
        let full = "http://www.opengis.net/def/crs/EPSG/0/25832".to_string();
        assert_eq!(crs(name).0, Crs::Other(full), "{name}");
    }
}

/// A map must not guess. A query takes what it can read.
#[test]
fn only_a_map_refuses_contradictions() {
    for gml in [
        r#"<Point srsName="EPSG:4326"><pos srsName="CRS84">1 2</pos></Point>"#,
        r#"<LineString><coordinates decimal=",">1,2 3,4</coordinates></LineString>"#,
        r#"<LineString><coordinates cs=";">1,2 3,4</coordinates></LineString>"#,
        "<LineString><pos>1 2 3 4</pos></LineString>",
        "<Envelope><lowerCorner>1 2 9 9</lowerCorner><upperCorner>3 4</upperCorner></Envelope>",
        "<Envelope><lowerCorner>1 2</lowerCorner><upperCorner>3 4 9 9</upperCorner></Envelope>",
        "<Point><pos>1 2<![CDATA[3]]></pos></Point>",
        "<Point><pos>1 2<sub/></pos></Point>",
    ] {
        assert!(parse_gml_literal(gml).is_ok(), "{gml}");
        assert!(parse_gml_for_drawing(gml).is_err(), "{gml}");
    }
    // The separators of `coordinates` mean nothing elsewhere.
    for gml in [
        r#"<Point><pos decimal=",">1 2</pos></Point>"#,
        r#"<LineString cs=";"><posList ts=";">1 2 3 4</posList></LineString>"#,
        r#"<LineString><posList count="2">1 2 3 4</posList></LineString>"#,
    ] {
        assert_eq!(parse_gml_for_drawing(gml).unwrap(), parse_gml_literal(gml).unwrap(), "{gml}");
    }
}

/// Two mistakes of one kind must not cancel out.
#[test]
fn a_second_mistake_does_not_hide_the_first() {
    let wrapped = |text: &str| {
        format!("<MultiPoint><pointMember>{text}<Point><pos>1 2</pos></Point></pointMember></MultiPoint>")
    };
    let expected: Geometry<f64> = MultiPoint::from(vec![(1.0, 2.0)]).into();
    for text in ["", " ", "<![CDATA[ ]]>", "&#32;", "&#10;&#9;"] {
        assert_eq!(parse_gml_literal(&wrapped(text)).unwrap().geometry, expected, "{text}");
    }
    for text in ["a", "<![CDATA[a]]>", "&#97;", "&amp;", "&other;"] {
        for text in [text.to_string(), format!("{text}{text}"), format!("{text} ")] {
            assert!(parse_gml_literal(&wrapped(&text)).is_err(), "{text}");
        }
    }

    // An empty list is an empty point, unless it has an attribute that can't be read.
    let empty = |attributes: &str| parse_gml_literal(&format!("<Point><posList {attributes}/></Point>"));
    assert!(matches!(empty("").unwrap().geometry, Geometry::MultiPoint(p) if p.0.is_empty()));
    assert!(empty(r#"a="1" b="2""#).is_ok());
    for attributes in [r#"a="&x;""#, r#"a="&x;" b="&x;""#, r#"a="&x;" b="1""#] {
        assert!(empty(attributes).is_err(), "{attributes}");
    }
}

#[test]
fn coordinates_straight_in_the_element() {
    let point = parse_gml_literal("<Point>1 2</Point>").unwrap();
    assert_eq!(point.geometry, Point::new(1.0, 2.0).into());
    let line = parse_gml_literal("<LineString>1 2 3 4</LineString>").unwrap();
    assert_eq!(line.geometry, LineString::from(vec![(1.0, 2.0), (3.0, 4.0)]).into());
    let corners = "<pos>1 2</pos><pos>3 5</pos>";
    let envelope = parse_gml_literal(&format!("<Envelope>{corners}</Envelope>")).unwrap();
    let ring = "<exterior><LinearRing><posList>1 2 3 2 3 5 1 5 1 2</posList></LinearRing></exterior>";
    let polygon = parse_gml_literal(&format!("<Polygon>{ring}</Polygon>")).unwrap();
    assert!(sparq_geo::geof::sf_equals(&envelope, &polygon).unwrap());
    for corners in ["<pos>1 2</pos>", "<pos>1 2</pos><pos>3 5</pos><pos>6 7</pos>"] {
        assert!(parse_gml_literal(&format!("<Envelope>{corners}</Envelope>")).is_err());
    }
}

#[test]
fn an_arc_through_three_points_has_the_right_vertices() {
    // Short and long arcs in both directions. No centre coordinate and no angle is zero.
    for (from, sweep) in [(20.0, 101.0), (20.0, -101.0), (200.0, 312.0), (-75.0, -252.0), (10.0, 3.0)] {
        for centre in [[3.0, -2.0], [-7.0, 11.0]] {
            let expected = arc(centre, 5.0, from, sweep);
            let control: Vec<_> = [0.0, 0.3, 1.0]
                .iter()
                .map(|t| arc(centre, 5.0, from + sweep * t, 1.0)[0])
                .collect();
            for tag in ["Arc", "ArcString"] {
                let found = curve(&format!("<{tag}>{}</{tag}>", pos_list(&control))).unwrap();
                assert_vertices(&found, &expected);
            }
        }
    }
    // On one line there is no circle.
    let straight = [(1.0, 1.0), (2.0, 3.0), (3.0, 5.0)].map(Coord::from);
    assert_vertices(&curve(&format!("<Arc>{}</Arc>", pos_list(&straight))).unwrap(), &straight);
}

#[test]
fn arcs_keep_their_shape_at_every_size() {
    // A few centimetres in degrees, and a few metres in a projected system.
    for (centre, radius, tolerance) in [
        ([3.0, -2.0], 5e-7, 1e-14),
        ([500_003.0, 4_649_998.0], 5.0, 1e-8),
    ] {
        let expected = arc(centre, radius, 20.0, 101.0);
        let control = [20.0, 60.0, 121.0].map(|angle| arc(centre, radius, angle, 1.0)[0]);
        let found = curve(&format!("<Arc>{}</Arc>", pos_list(&control))).unwrap();
        assert_eq!(found.len(), expected.len());
        for (a, b) in found.iter().zip(&expected) {
            assert!(
                (a.x - b.x).hypot(a.y - b.y) < tolerance,
                "{a:?} is not {b:?}"
            );
        }
    }
    // Rounded ordinates of a straight line are on a huge circle, or on none.
    let on_line = |t: f64| Coord::from((500_000.1 + 0.7 * t, 4_649_776.3 + 0.1 * t));
    let found = curve(&format!(
        "<Arc>{}</Arc>",
        pos_list(&[0.0, 1.0, 3.0].map(on_line))
    ))
    .unwrap();
    assert!(
        found[0] == on_line(0.0) && found[found.len() - 1] == on_line(3.0),
        "{found:?}"
    );
    assert!(
        found.len() == 2 || found[1] == on_line(1.0) && found.len() == 3,
        "{found:?}"
    );
}

#[test]
fn arcs_and_lines_share_the_point_where_they_meet() {
    // Three arcs, each from the end of the one before.
    let corner = |centre: [f64; 2], angle: f64| arc(centre, 2.0, angle, 1.0)[0];
    let (a, b, c) = ([1.0, 5.0], [5.0, 5.0], [9.0, 5.0]);
    let control = [
        corner(a, 180.0),
        corner(a, 90.0),
        corner(a, 0.0),
        corner(b, 270.0),
        corner(b, 0.0),
        corner(c, 90.0),
        corner(c, 0.0),
    ];
    let whole = [
        &arc(a, 2.0, 180.0, -180.0)[..],
        &arc(b, 2.0, 180.0, 180.0)[1..],
        &arc(c, 2.0, 180.0, -180.0)[1..],
    ];
    for (arcs, points) in [(1, 3), (2, 5), (3, 7)] {
        let gml = format!("<ArcString>{}</ArcString>", pos_list(&control[..points]));
        assert_vertices(&curve(&gml).unwrap(), &whole[..arcs].concat());
    }
    for points in [1, 2, 4, 6] {
        let gml = format!("<ArcString>{}</ArcString>", pos_list(&control[..points]));
        assert!(curve(&gml).is_err(), "{points} points");
    }

    // A point is left out only if it is the end of the segment before.
    let line = |text: &str| format!("<LineStringSegment><posList>{text}</posList></LineStringSegment>");
    for (next, length) in [("3 4 5 6", 3), ("3 5 5 6", 4), ("2 4 5 6", 4), ("-3 4 5 6", 4), ("3 -4 5 6", 4)] {
        assert_eq!(curve(&(line("1 2 3 4") + &line(next))).unwrap().len(), length, "{next}");
    }
}

fn shortest_segment(line: &LineString<f64>) -> f64 {
    line.lines().map(|l| l.dx().hypot(l.dy())).fold(f64::MAX, f64::min)
}

/// The computed end of an arc differs from the written point in the last digit.
#[test]
fn an_arc_ends_at_the_written_points() {
    let relate = |curve: &str, point: Coord<f64>, relation: fn(&_, &_) -> Result<bool, GeoError>| {
        let point = parse_gml_literal(&format!("<Point><pos>{} {}</pos></Point>", point.x, point.y));
        relation(&parse_gml_literal(curve).unwrap(), &point.unwrap()).unwrap()
    };
    for turn in 0..36 {
        let [start, middle, end] = [0.0, 80.0, 171.0]
            .map(|angle| arc([3.0, -2.0], 5.0, f64::from(turn * 10) + angle, 1.0)[0]);
        let points = pos_list(&[start, middle, end]);
        let open = format!("<Curve><segments><Arc>{points}</Arc></segments></Curve>");
        for point in [start, end] {
            assert!(relate(&open, point, sparq_geo::geof::sf_touches), "{turn}: {point:?}");
        }
        // Closed by a line between the same points: a ring without a spike.
        let chord = format!("<LineStringSegment>{}</LineStringSegment>", pos_list(&[end, start]));
        let ring = format!(
            "<Surface><patches><PolygonPatch><exterior><Ring><curveMember><Curve><segments>\
             <Arc>{points}</Arc>{chord}</segments></Curve></curveMember></Ring></exterior>\
             </PolygonPatch></patches></Surface>"
        );
        let Geometry::Polygon(p) = parse_gml_literal(&ring).unwrap().geometry else { panic!() };
        assert!(shortest_segment(p.exterior()) > 0.1, "{turn}");
        assert_eq!(p.exterior().0.len(), arc([0.0; 2], 1.0, 0.0, 171.0).len() + 1);
    }
}

/// The same for the end of a full circle, which is also the end of its ring.
#[test]
fn a_ring_of_one_circle_is_closed_without_a_spike() {
    for start in 0..36 {
        let ring = format!(
            "<Surface><patches><PolygonPatch><exterior><Ring><curveMember><Curve><segments>\
             <ArcByCenterPoint><pos>3 -2</pos><radius>5</radius><startAngle>{}</startAngle>\
             </ArcByCenterPoint></segments></Curve></curveMember></Ring></exterior>\
             </PolygonPatch></patches></Surface>",
            start * 10
        );
        let Geometry::Polygon(p) = parse_gml_literal(&ring).unwrap().geometry else { panic!() };
        assert_eq!(p.exterior().0.first(), p.exterior().0.last());
        assert!(shortest_segment(p.exterior()) > 0.1, "{start}");
    }
}

#[test]
fn an_arc_by_its_centre_has_the_right_vertices() {
    let by_centre = |radius: &str, start: f64, end: Option<f64>| {
        let end = end.map_or(String::new(), |end| format!("<endAngle>{end}</endAngle>"));
        curve(&format!(
            "<ArcByCenterPoint><pos>3 -2</pos><radius>{radius}</radius>\
             <startAngle>{start}</startAngle>{end}</ArcByCenterPoint>"
        ))
    };
    for (start, end, sweep) in [
        (30.0, Some(131.0), 101.0),
        (131.0, Some(30.0), -101.0),
        (30.0, Some(32.0), 2.0),
        (30.0, Some(30.0), 360.0),
        (30.0, None, 360.0),
        (30.0, Some(390.0), 360.0),
        // The first turn, and then the rest.
        (30.0, Some(30.0 + 2.0 * 360.0 + 44.0), 404.0),
        (30.0, Some(30.0 - 2.0 * 360.0 - 44.0), -404.0),
    ] {
        let found = by_centre("4", start, end).unwrap();
        assert_vertices(&found, &arc([3.0, -2.0], 4.0, start, sweep));
    }
    for radius in ["0", "-1", "NaN", "inf"] {
        assert!(by_centre(radius, 0.0, Some(90.0)).is_err(), "{radius}");
    }
}

#[test]
fn an_unknown_entity_is_an_error_however_often_it_occurs() {
    for text in ["1 2", "1 2&x;", "1 &x;&x; 2", "1 &x;&y;&x; 2"] {
        let point = format!("<Point><pos>{text}</pos></Point>");
        assert_eq!(parse_gml_literal(&point).is_ok(), text == "1 2", "{text}");
    }
}

/// An entity that stands for blanks changes nothing, if all declarations are correct.
#[test]
fn a_wrong_declaration_of_an_entity_makes_the_others_unknown() {
    let read = |declaration: &str| {
        parse_gml_literal(&format!(
            "<!DOCTYPE Point [{declaration}<!ENTITY gap ' '>]><Point>&gap;<pos>1 2</pos></Point>"
        ))
    };
    for correct in ["", "<!ENTITY word 'one'>", "<!ENTITY tab '&#9;'>"] {
        assert!(read(correct).is_ok(), "{correct}");
    }
    for wrong in [
        "<!ENTITY amp ' '>",
        "<!ENTITY 1st ' '>",
        "<!ENTITY bell '&#7;'>",
        "<!ENTITY part '%x;'>",
    ] {
        assert!(read(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn a_ring_needs_four_coordinates() {
    let ring = |points: &str| {
        parse_gml_literal(&format!(
            "<Surface><patches><PolygonPatch><exterior><Ring><curveMember><Curve><segments>\
             <LineStringSegment><posList>{points}</posList></LineStringSegment>\
             </segments></Curve></curveMember></Ring></exterior></PolygonPatch></patches></Surface>"
        ))
    };
    let triangle = ring("0 0 4 0 0 4 0 0").unwrap();
    assert_eq!(triangle.to_wkt_literal(), "POLYGON((0 0,4 0,0 4,0 0))");
    assert!(ring("0 0 4 0 0 0").is_err());
}
