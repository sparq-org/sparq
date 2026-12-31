use geo::orient::{Direction, Orient};
use geo::{CoordsIter, Geometry, LineString, Polygon};
use serde_json::{json, Value};
use sparq_geo::{
    gml::parse_gml_for_drawing,
    parse_geometry_literal,
    reproject::to_crs84_for_drawing,
    vocab::{GML_LITERAL, WKT_LITERAL},
};

/// Count every ring and collection member against the same drawing budget.
const MAX_SHAPE_POINTS: usize = 10_000;
const MAX_LITERAL_BYTES: usize = 1 << 20;

pub(super) fn geojson(value: &str, datatype: &str) -> Result<Value, String> {
    if value.len() > MAX_LITERAL_BYTES {
        return Err(format!(
            "Geometry literal exceeds {MAX_LITERAL_BYTES} bytes"
        ));
    }
    let parsed = if datatype == GML_LITERAL {
        parse_gml_for_drawing(value)
    } else {
        parse_geometry_literal(value, datatype)
    }
    .map_err(|e| e.to_string())?;
    let points = parsed.geometry.coords_count();
    if points == 0 {
        return Err("Empty geometry".into());
    }
    if points > MAX_SHAPE_POINTS {
        return Err(format!(
            "Geometry exceeds the limit of {MAX_SHAPE_POINTS} points"
        ));
    }
    if datatype == WKT_LITERAL {
        check_wkt(value, points)?;
    }
    let geo = to_crs84_for_drawing(&parsed).map_err(|e| e.to_string())?;
    geometry(&geo.geometry)
}

// The WKT reader stops at the first geometry and geo-types closes open rings.
// A drawing must account for exactly the positions the caller supplied.
fn check_wkt(value: &str, points: usize) -> Result<(), String> {
    let text = value.trim();
    let body = text
        .strip_prefix('<')
        .and_then(|s| s.split_once('>'))
        .map_or(text, |(_, s)| s);
    let mut depth = 0_usize;
    let mut written = 0;
    for (i, c) in body.char_indices() {
        match c {
            '(' | ',' => {
                if c == '(' {
                    depth += 1;
                }
                // A coordinate tuple starts with a number after '(' or ','.
                if body[i + 1..]
                    .trim_start()
                    .starts_with(|ch: char| ch.is_ascii_digit() || matches!(ch, '+' | '-' | '.'))
                {
                    written += 1;
                }
            }
            ')' => {
                depth = depth.checked_sub(1).ok_or("Unexpected ')' in WKT")?;
                if depth == 0 && i + 1 != body.len() {
                    return Err("Unexpected text after the WKT geometry".into());
                }
            }
            _ => {}
        }
    }
    if written != points {
        return Err("Geometry has an incomplete ring or coordinate sequence".into());
    }
    Ok(())
}

fn line(l: &LineString) -> Result<Vec<[f64; 2]>, String> {
    if l.0.len() < 2 {
        return Err("A line needs at least two points".into());
    }
    Ok(l.coords().map(|c| [c.x, c.y]).collect())
}

fn polygon(p: &Polygon) -> Result<Vec<Vec<[f64; 2]>>, String> {
    let p = p.orient(Direction::Default);
    std::iter::once(p.exterior())
        .chain(p.interiors())
        .map(|ring| {
            if ring.0.len() < 4 {
                return Err("A polygon needs a closed ring of at least four points".into());
            }
            line(ring)
        })
        .collect()
}

fn geometry(g: &Geometry) -> Result<Value, String> {
    if g.coords_count() == 0 {
        return Err("Empty geometry in collection".into());
    }
    Ok(match g {
        Geometry::Point(p) => json!({"type":"Point", "coordinates":[p.x(), p.y()]}),
        Geometry::LineString(l) => json!({"type":"LineString", "coordinates":line(l)?}),
        Geometry::Polygon(p) => json!({"type":"Polygon", "coordinates":polygon(p)?}),
        Geometry::MultiPoint(m) => json!({
            "type":"MultiPoint",
            "coordinates":m.iter().map(|p| [p.x(), p.y()]).collect::<Vec<_>>(),
        }),
        Geometry::MultiLineString(m) => json!({
            "type":"MultiLineString",
            "coordinates":m.iter().map(line).collect::<Result<Vec<_>, _>>()?,
        }),
        Geometry::MultiPolygon(m) => json!({
            "type":"MultiPolygon",
            "coordinates":m.iter().map(polygon).collect::<Result<Vec<_>, _>>()?,
        }),
        Geometry::GeometryCollection(m) => json!({
            "type":"GeometryCollection",
            "geometries":m.iter().map(geometry).collect::<Result<Vec<_>, _>>()?,
        }),
        _ => return Err("Unsupported geometry for drawing".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_geo::vocab::EPSG_4326;

    #[test]
    fn axes_and_projection() {
        let point = json!({"type":"Point", "coordinates":[2.0, 48.0]});
        assert_eq!(geojson("POINT(2 48)", WKT_LITERAL).unwrap(), point);
        assert_eq!(
            geojson(&format!("<{EPSG_4326}> POINT(48 2)"), WKT_LITERAL).unwrap(),
            point
        );
        assert_eq!(
            geojson(
                "<gml:Point><gml:pos>2 48</gml:pos></gml:Point>",
                GML_LITERAL
            )
            .unwrap(),
            point
        );
        let mercator = geojson(
            "<http://www.opengis.net/def/crs/EPSG/0/3857> POINT(111319.49079327357 0)",
            WKT_LITERAL,
        )
        .unwrap();
        assert!((mercator["coordinates"][0].as_f64().unwrap() - 1.0).abs() < 1e-8);
        assert!(mercator["coordinates"][1].as_f64().unwrap().abs() < 1e-8);
    }

    #[test]
    fn geographic_source_must_not_wrap() {
        for point in ["2 480", "98 2"] {
            let value = format!("<http://www.opengis.net/def/crs/EPSG/0/4258> POINT({point})");
            assert!(geojson(&value, WKT_LITERAL).is_err(), "{point}");
        }
    }

    #[test]
    fn mercator_source_must_be_inside_the_world_square() {
        for point in ["1e9 0", "0 -20037509", "-20037509 0", "0 20037509"] {
            let value = format!("<http://www.opengis.net/def/crs/EPSG/0/3857> POINT({point})");
            assert!(geojson(&value, WKT_LITERAL).is_err(), "{point}");
        }
        assert!(geojson(
            "<http://www.opengis.net/def/crs/EPSG/0/3857> POINT(20037508.342789244 0)",
            WKT_LITERAL
        )
        .is_ok());
    }

    #[test]
    fn projected_points_must_round_trip() {
        for (code, point) in [
            (32631, "500000 5300000"),
            (27700, "530000 180000"),
            (2154, "700000 6600000"),
        ] {
            let value = format!("<http://www.opengis.net/def/crs/EPSG/0/{code}> POINT({point})");
            geojson(&value, WKT_LITERAL).unwrap();
        }
        assert!(geojson(
            "<http://www.opengis.net/def/crs/EPSG/0/32631> POINT(500000 40000000)",
            WKT_LITERAL
        )
        .is_err());
    }

    #[test]
    fn gml_epsg_aliases_keep_query_axis_order() {
        for name in [
            "urn:ogc:def:crs:EPSG:6.6:4326",
            "http://www.opengis.net/gml/srs/epsg.xml#4326",
        ] {
            let value = format!(r#"<Point srsName="{name}"><pos>48 2</pos></Point>"#);
            let parsed = sparq_geo::parse_gml_literal(&value).unwrap();
            assert_eq!(
                geojson(&value, GML_LITERAL).unwrap(),
                geometry(&parsed.geometry).unwrap()
            );
        }
        for name in [
            "urn:ogc:def:crs:EPSG:6.6:3857",
            "http://www.opengis.net/gml/srs/epsg.xml#3857",
        ] {
            let value =
                format!(r#"<Point srsName="{name}"><pos>111319.49079327357 0</pos></Point>"#);
            let point = geojson(&value, GML_LITERAL).unwrap();
            assert!((point["coordinates"][0].as_f64().unwrap() - 1.0).abs() < 1e-8);
        }
    }

    #[test]
    fn world_extents_keep_their_corners() {
        let world = json!([[-180.0, -90.0], [180.0, -90.0], [180.0, 90.0], [-180.0, 90.0]]);
        for epsg in [4326, 4258, 4269] {
            let line = format!(
                "<http://www.opengis.net/def/crs/EPSG/0/{epsg}> \
                 LINESTRING(-90 -180, -90 180, 90 180, 90 -180)"
            );
            assert_eq!(geojson(&line, WKT_LITERAL).unwrap()["coordinates"], world, "{epsg}");
        }
        for edge in ["20037508.342789244", "20037508.34278925", "20037508.3428"] {
            let line = format!(
                "<http://www.opengis.net/def/crs/EPSG/0/3857> LINESTRING(-{edge} 0, {edge} 0)"
            );
            let ends = &geojson(&line, WKT_LITERAL).unwrap()["coordinates"];
            for (i, lon) in [(0, -180.0), (1, 180.0)] {
                assert!((ends[i][0].as_f64().unwrap() - lon).abs() < 1e-9, "{edge}: {ends}");
            }
        }
        let outside = "<http://www.opengis.net/def/crs/EPSG/0/3857> POINT(20037509 0)";
        assert!(geojson(outside, WKT_LITERAL).is_err());
    }

    #[test]
    fn gml_uses_one_identifiable_crs() {
        for invalid in [
            r#"<Point srsName="urn:unknown:4326"><pos>48 2</pos></Point>"#,
            r#"<Point srsName="urn:unknown:CRS84"><pos>48 2</pos></Point>"#,
            r#"<Point><pos srsName="urn:unknown">48 2</pos></Point>"#,
            r#"<Point><pos srsName="EPSG:4326">48 2</pos></Point>"#,
        ] {
            let error = geojson(invalid, GML_LITERAL).unwrap_err();
            assert!(error.contains("CRS"), "{error}");
        }
        let valid = r#"<Point srsName="EPSG:4326"><pos srsName="urn:ogc:def:crs:EPSG::4326">48 2</pos></Point>"#;
        assert_eq!(
            geojson(valid, GML_LITERAL).unwrap()["coordinates"],
            json!([2.0, 48.0])
        );
        let projected = r#"<Point srsName="EPSG:3857"><pos>111319.49079327357 0</pos></Point>"#;
        let point = geojson(projected, GML_LITERAL).unwrap();
        assert!((point["coordinates"][0].as_f64().unwrap() - 1.0).abs() < 1e-8);
    }

    #[test]
    fn geojson_ring_order() {
        let value = geojson(
            "POLYGON((0 0,0 4,4 4,4 0,0 0),(1 1,2 1,2 2,1 1))",
            WKT_LITERAL,
        )
        .unwrap();
        assert_eq!(value["coordinates"][0][1], json!([4.0, 0.0]));
        assert_eq!(value["coordinates"][1][1], json!([2.0, 2.0]));
    }

    #[test]
    fn multiple_members_and_holes() {
        let value = geojson("GEOMETRYCOLLECTION(MULTIPOINT((1 2),(2 3)),MULTILINESTRING((0 1,2 3)),MULTIPOLYGON(((0 0,4 0,4 4,0 4,0 0),(1 1,1 2,2 2,1 1))))", WKT_LITERAL).unwrap();
        let members = &value["geometries"];
        assert_eq!(value["type"], "GeometryCollection");
        assert_eq!(members[0]["coordinates"][1], json!([2.0, 3.0]));
        assert_eq!(members[1]["coordinates"][0][0], json!([0.0, 1.0]));
        assert_eq!(members[2]["coordinates"][0][1][2], json!([2.0, 2.0]));
    }

    #[test]
    fn refuse_to_guess() {
        for value in [
            "",
            "POINT EMPTY",
            "POINT(0 91)",
            "POINT(181 0)",
            "POINT(NaN 0)",
            "POINT(1e500 0)",
            "POINT(x 1)",
            "<urn:unknown> POINT(0 0)",
            "LINESTRING(1 1)",
            "POLYGON((0 0,1 1))",
        ] {
            assert!(geojson(value, WKT_LITERAL).is_err(), "{value}");
        }
        assert!(geojson("POINT(0 0)", "urn:wrong").is_err());
        assert!(geojson("<gml:Point>", GML_LITERAL).is_err());
        assert!(geojson(&" ".repeat(MAX_LITERAL_BYTES + 1), GML_LITERAL).is_err());
    }

    #[test]
    fn draw_only_the_positions_written() {
        for invalid in [
            "POINT(1 2) POINT(3 4)",
            "POINT(1 2) garbage",
            "POINT(1 2))",
            "POLYGON((0 0,1 0,1 1))",
            "GEOMETRYCOLLECTION(POINT(1 1),POLYGON((0 0,1 0,1 1)))",
        ] {
            assert!(geojson(invalid, WKT_LITERAL).is_err(), "{invalid}");
        }
        for valid in [
            " POINT Z (+1.5 -2e1 3) ",
            "MULTIPOINT(1 2, 2 3)",
            "MULTIPOINT((1 2), (2 3))",
            "POLYGON((0 0,1 0,1 1,0 0))",
        ] {
            assert!(geojson(valid, WKT_LITERAL).is_ok(), "{valid}");
        }
        for invalid in [
            "<Point><pos>2 3</pos><posList>4 5</posList></Point>",
            "<Point><posList>2 3</posList><posList>4 5</posList></Point>",
            "<Point><pos>2 3</pos>4 5</Point>",
            r#"<Point srsDimension="bad"><pos>2 3</pos></Point>"#,
            r#"<Point><posList count="2">2 3</posList></Point>"#,
            "<LineString><pos>1 2 3 4</pos></LineString>",
            "<Polygon><exterior><LinearRing><posList>0 0 1 0 1 1 0 1</posList></LinearRing></exterior></Polygon>",
        ] {
            assert!(geojson(invalid, GML_LITERAL).is_err(), "{invalid}");
        }
        for valid in [
            "<LineString><pos>1 2</pos><pos>3 4</pos></LineString>",
            r#"<LineString><posList count="2">1 2 3 4</posList></LineString>"#,
            r#"<LineString srsDimension="3"><posList>1 2 3 4 5 6</posList></LineString>"#,
            "<Polygon><exterior><LinearRing><posList>0 0 1 0 1 1 0 0</posList></LinearRing></exterior></Polygon>",
        ] {
            assert!(geojson(valid, GML_LITERAL).is_ok(), "{valid}");
        }
    }

    #[test]
    fn literal_byte_limit_is_inclusive() {
        let mut value = String::from("POINT(2 3)");
        value.push_str(&" ".repeat(1_048_576 - value.len()));
        assert!(geojson(&value, WKT_LITERAL).is_ok());
        value.push(' ');
        assert!(geojson(&value, WKT_LITERAL).unwrap_err().contains("bytes"));
    }

    #[test]
    fn point_limit_is_per_geometry() {
        let line = format!("LINESTRING({}0 1)", "0 0,".repeat(MAX_SHAPE_POINTS - 1));
        assert!(geojson(&line, WKT_LITERAL).is_ok());
        let collection = format!("GEOMETRYCOLLECTION({line}, POINT(1 1))");
        let error = geojson(&collection, WKT_LITERAL).unwrap_err();
        assert!(
            error.contains(&format!("{MAX_SHAPE_POINTS} points")),
            "{error}"
        );
    }
}
