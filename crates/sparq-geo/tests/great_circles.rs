//! Distances in metres on the sphere, checked against points along each edge, and the
//! index checked against the distances.

use geo_types::{Coord, Geometry, LineString, MultiPoint, Point, Polygon, Rect};
use sparq_core::Graph;
use sparq_geo::{geof, parse_wkt_literal, GeoIndex};

const RADIUS: f64 = 6_371_008.8;
const DEGREE: f64 = std::f64::consts::PI * RADIUS / 180.0;

/// Random whole numbers from a fixed start.
struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % n) as f64
    }

    fn point(&mut self) -> Coord<f64> {
        Coord {
            x: self.below(361) - 180.0,
            y: self.below(179) - 89.0,
        }
    }

    /// A line of `n` points, each at most `step` degrees from the one before.
    fn line(&mut self, n: usize, step: u64) -> LineString<f64> {
        let mut at = self.point();
        let mut line = vec![at];
        while line.len() < n {
            let mut turn =
                |v: f64, most: f64| (v + self.below(2 * step + 1) - step as f64).clamp(-most, most);
            at = Coord {
                x: turn(at.x, 180.0),
                y: turn(at.y, 89.0),
            };
            line.push(at);
        }
        LineString(line)
    }
}

fn vector(c: Coord<f64>) -> [f64; 3] {
    let (x, y) = (c.x.to_radians(), c.y.to_radians());
    [y.cos() * x.cos(), y.cos() * x.sin(), y.sin()]
}

fn angle(u: [f64; 3], v: [f64; 3]) -> f64 {
    let chord: f64 = (0..3).map(|i| (u[i] - v[i]).powi(2)).sum();
    2.0 * (chord.sqrt() / 2.0).min(1.0).asin()
}

/// Points along the arcs of a line, at most `gap` radians apart.
fn along(line: &LineString<f64>, gap: f64) -> Vec<[f64; 3]> {
    let mut out: Vec<_> = line.0.iter().map(|c| vector(*c)).collect();
    for edge in line.0.windows(2) {
        let (u, v) = (vector(edge[0]), vector(edge[1]));
        let whole = angle(u, v);
        // The way between opposite points is not defined.
        assert!(whole.to_degrees() < 179.5);
        let steps = (whole / gap).ceil() as usize;
        for i in 1..steps {
            let t = i as f64 / steps as f64;
            let (p, q) = (((1.0 - t) * whole).sin(), (t * whole).sin());
            out.push([0, 1, 2].map(|k| (p * u[k] + q * v[k]) / whole.sin()));
        }
    }
    out
}

fn has_opposite_ends(line: &LineString<f64>) -> bool {
    line.0
        .windows(2)
        .any(|e| angle(vector(e[0]), vector(e[1])).to_degrees() > 179.0)
}

fn wkt(text: &str) -> Geometry<f64> {
    parse_wkt_literal(text).unwrap().geometry
}

fn metres(a: &str, b: &str) -> f64 {
    let (a, b) = (wkt(a), wkt(b));
    let d = geof::distance_meters(&a, &b).unwrap();
    assert_eq!(geof::distance_meters(&b, &a).unwrap(), d);
    d
}

fn close(got: f64, want: f64) {
    assert!(
        (got - want).abs() <= 1e-6 * want.max(1.0),
        "{got} instead of {want}"
    );
}

#[test]
fn an_edge_is_an_arc_of_a_great_circle() {
    // From (0,40) and (60,40) the highest point is at 30 degrees east.
    let top = (40f64.to_radians().tan() / 30f64.to_radians().cos())
        .atan()
        .to_degrees();
    close(
        metres("LINESTRING(0 40,60 40)", "POINT(30 60)"),
        (60.0 - top) * DEGREE,
    );
    close(
        metres("LINESTRING(0 -40,60 -40)", "POINT(30 -60)"),
        (60.0 - top) * DEGREE,
    );
    // Past an end of the edge the end is the nearest point.
    close(
        metres("LINESTRING(0 0,60 0)", "POINT(-10 0)"),
        10.0 * DEGREE,
    );
    close(metres("LINESTRING(0 0,60 0)", "POINT(80 0)"), 20.0 * DEGREE);
    // Seen from a pole, each point of the equator is equally far.
    close(metres("LINESTRING(0 0,60 0)", "POINT(7 90)"), 90.0 * DEGREE);
    // An edge between two meridians that are opposite runs over the pole.
    close(metres("LINESTRING(10 80,-170 70)", "POINT(100 90)"), 0.0);
}

#[test]
fn an_edge_takes_the_shorter_way_over_the_date_line() {
    close(
        metres("LINESTRING(170 0,-170 0)", "POINT(180 3)"),
        3.0 * DEGREE,
    );
    close(
        metres("LINESTRING(170 0,-170 0)", "LINESTRING(175 -4,175 4)"),
        0.0,
    );
    close(
        metres("LINESTRING(170 0,-170 0)", "LINESTRING(175 2,176 4)"),
        2.0 * DEGREE,
    );
}

#[test]
fn edges_that_cross_on_the_sphere_have_no_distance() {
    let edge = "LINESTRING(0 50,40 50)";
    assert_eq!(metres(edge, "LINESTRING(20 50.1,20 60)"), 0.0);
    // The other line crosses the same great circle, but outside of the edge.
    assert!(metres(edge, "LINESTRING(50 40,50 60)") > 5.0 * DEGREE);
    // It crosses the opposite half of that great circle.
    assert!(metres(edge, "LINESTRING(-160 -40,-160 -60)") > 90.0 * DEGREE);
}

#[test]
fn what_meets_in_degrees_has_no_distance() {
    // The arc runs north of this point, but the line in degrees goes through it.
    assert_eq!(metres("LINESTRING(0 50,40 50)", "POINT(20 50)"), 0.0);
    let area = "POLYGON((0 0,30 0,30 30,0 30,0 0),(10 10,20 10,20 20,10 20,10 10))";
    assert_eq!(metres(area, "POINT(5 5)"), 0.0);
    assert_eq!(metres(area, "LINESTRING(4 4,6 6)"), 0.0);
    // A point in the hole is as far as the border of the hole.
    let up = (10f64.to_radians().tan() / 5f64.to_radians().cos())
        .atan()
        .to_degrees();
    close(metres(area, "POINT(15 11)"), (11.0 - up) * DEGREE);
}

#[test]
fn each_kind_of_geometry_has_a_distance() {
    let from = "POINT(0 10)";
    close(metres("POINT(0 13)", from), 3.0 * DEGREE);
    close(
        metres("MULTIPOINT((0 15),(0 13),(0 16))", from),
        3.0 * DEGREE,
    );
    close(
        metres("MULTILINESTRING((0 15,0 16),(0 13,0 14))", from),
        3.0 * DEGREE,
    );
    close(
        metres(
            "MULTIPOLYGON(((0 15,1 16,0 16,0 15)),((0 13,1 14,0 14,0 13)))",
            from,
        ),
        3.0 * DEGREE,
    );
    let collection = "GEOMETRYCOLLECTION(POINT EMPTY,POINT(0 15),LINESTRING(0 14,0 13))";
    close(metres(collection, from), 3.0 * DEGREE);
    // One written point is a line without a length.
    close(metres("LINESTRING(0 13)", from), 3.0 * DEGREE);
    close(metres("LINESTRING(0 13,0 13)", from), 3.0 * DEGREE);

    let from = Geometry::Point(Point::new(0.0, 10.0));
    let corner = |x, y| Coord { x, y };
    let shapes: [Geometry<f64>; 3] = [
        Rect::new(corner(0.0, 13.0), corner(2.0, 15.0)).into(),
        geo_types::Triangle(corner(0.0, 15.0), corner(0.0, 13.0), corner(3.0, 16.0)).into(),
        geo_types::Line::new(corner(0.0, 15.0), corner(0.0, 13.0)).into(),
    ];
    for shape in shapes {
        close(geof::distance_meters(&from, &shape).unwrap(), 3.0 * DEGREE);
    }
    for empty in [
        "POINT EMPTY",
        "LINESTRING EMPTY",
        "POLYGON EMPTY",
        "GEOMETRYCOLLECTION EMPTY",
    ] {
        assert!(geof::distance_meters(&from, &wkt(empty)).is_err());
        assert!(geof::distance_meters(&wkt("LINESTRING(0 0,1 1)"), &wkt(empty)).is_err());
    }
}

#[test]
fn opposite_points_are_half_the_earth_apart() {
    // The rounded formula takes the arcsine of a little more than one for some of them.
    for x in 0..180 {
        for y in -90..=90 {
            let (x, y) = (f64::from(x) + 0.1, f64::from(y) * 0.99);
            let there = Point::new(x - 180.0, -y).into();
            let d = geof::distance_meters(&Point::new(x, y).into(), &there).unwrap();
            assert!((d - 180.0 * DEGREE).abs() < 1.0, "{x} {y}: {d}");
        }
    }
}

#[test]
fn small_shapes_keep_their_precision() {
    // One metre of a street, seen from 20 centimetres.
    let step = 1.0 / DEGREE;
    let street: Geometry<f64> = LineString(vec![
        Coord { x: 7.0, y: 0.0 },
        Coord {
            x: 7.0 + step,
            y: 0.0,
        },
    ])
    .into();
    let here = Point::new(7.0 + 0.4 * step, 0.2 * step).into();
    let d = geof::distance_meters(&here, &street).unwrap();
    assert!((d - 0.2).abs() < 1e-8, "{d}");
    // The same edge seen along its own great circle and from far away.
    let far = Point::new(97.0, 0.0).into();
    let d = geof::distance_meters(&far, &street).unwrap();
    assert!((d - (90.0 * DEGREE - 1.0)).abs() < 1e-5, "{d}");
}

#[test]
fn distances_agree_with_points_along_the_edges() {
    let gap = 0.01;
    let mut random = Random(5);
    let mut checked = 0;
    while checked < 1500 {
        let points = 2 + random.below(3) as usize;
        let step = [5, 40, 170][random.below(3) as usize];
        let line = random.line(points, step);
        let other = if random.below(2) == 0.0 {
            LineString(vec![random.point()])
        } else {
            random.line(2, step)
        };
        if has_opposite_ends(&line) || has_opposite_ends(&other) {
            continue;
        }
        checked += 1;
        let (a, b): (Geometry<f64>, Geometry<f64>) = match other.0[..] {
            [c] => (line.clone().into(), Point::from(c).into()),
            _ => (line.clone().into(), other.clone().into()),
        };
        let got = geof::distance_meters(&a, &b).unwrap() / RADIUS;
        let meets = geo::Intersects::intersects(&a, &b);
        let mut nearest = f64::MAX;
        for u in along(&line, gap) {
            for v in along(&other, gap) {
                nearest = nearest.min(angle(u, v));
            }
        }
        if meets {
            assert_eq!(got, 0.0);
        } else {
            // The nearest points lie at most half a gap from a sample on each edge.
            assert!(got <= nearest + 1e-9, "{a:?} {b:?}: {got} but {nearest}");
            assert!(nearest <= got + gap, "{a:?} {b:?}: {got} but {nearest}");
        }
    }
}

#[test]
fn the_index_finds_what_the_distance_finds() {
    let mut random = Random(11);
    let mut turtle = String::from("@prefix geo: <http://www.opengis.net/ont/geosparql#> .\n");
    let mut shapes = Vec::new();
    for i in 0..400 {
        let step = [3, 30, 170][i % 3];
        let line = random.line(2 + i % 3, step);
        let shape: Geometry<f64> = match i % 4 {
            0 => Point::from(line.0[0]).into(),
            1 => {
                MultiPoint::from(line.0.iter().map(|c| Point::from(*c)).collect::<Vec<_>>()).into()
            }
            2 => line.into(),
            _ => Polygon::new(line, vec![]).into(),
        };
        let text = sparq_geo::GeoGeometry {
            geometry: shape.clone(),
            crs: sparq_geo::Crs::Crs84,
        };
        turtle.push_str(&format!(
            "<urn:{i}> geo:asWKT \"{}\"^^geo:wktLiteral .\n",
            text.to_wkt_literal()
        ));
        shapes.push(shape);
    }
    let graph = Graph::load_str(&turtle, "turtle").unwrap();
    let index = GeoIndex::build(&graph);
    assert_eq!(index.len(), shapes.len());
    for _ in 0..400 {
        let center = Point::from(random.point());
        let distances: Vec<f64> = shapes
            .iter()
            .map(|shape| geof::distance_meters(&center.into(), shape).unwrap())
            .collect();
        // The radius is exactly the distance of one of them.
        let radius = distances[random.below(400) as usize];
        let mut want: Vec<f64> = distances.into_iter().filter(|d| *d <= radius).collect();
        want.sort_by(f64::total_cmp);
        let found = index.within_distance(center, radius, None);
        let got: Vec<f64> = found.iter().map(|(_, d)| *d).collect();
        assert_eq!(got, want, "within {radius} of {center:?}");
        assert_eq!(
            index.within_distance_literals(center, radius).len(),
            want.len()
        );
        let near: Vec<f64> = index.nearest(center, 7).iter().map(|(_, d)| *d).collect();
        assert_eq!(near[..want.len().min(7)], want[..want.len().min(7)]);
    }
}

#[test]
fn the_index_finds_a_point_that_is_exactly_as_far_as_the_radius() {
    let mut turtle = String::from("@prefix geo: <http://www.opengis.net/ont/geosparql#> .\n");
    let at = |i: i32| (f64::from(i) * 0.37 - 170.0, f64::from(i) * 0.19 - 85.0);
    for i in 0..900 {
        let (x, y) = at(i);
        turtle.push_str(&format!(
            "<urn:{i}> geo:asWKT \"POINT({x} {y})\"^^geo:wktLiteral .\n"
        ));
    }
    let index = GeoIndex::build(&Graph::load_str(&turtle, "turtle").unwrap());
    let mut centers = Vec::new();
    for i in 0..900 {
        let (x, y) = at(i);
        // To the north, to the south, on the opposite side of the Earth, and east of it.
        centers.push((i, Point::new(x, y + 0.7)));
        centers.push((i, Point::new(x, y - 3.3)));
        centers.push((
            i,
            Point::new(if x > 0.0 { x - 180.0 } else { x + 180.0 }, -y),
        ));
        centers.push((i, Point::new(x + 4.1, y)));
    }
    for (i, center) in centers {
        let (x, y) = at(i);
        let radius = geof::distance_meters(&center.into(), &Point::new(x, y).into()).unwrap();
        let name = format!("<urn:{i}>");
        assert!(
            index
                .within_distance(center, radius, None)
                .iter()
                .any(|(e, _)| e.to_string() == name),
            "{name} from {center:?}"
        );
    }
}

#[test]
fn the_index_finds_places_with_coordinates_out_of_range() {
    let turtle = r#"@prefix geo: <http://www.opengis.net/ont/geosparql#> .
<urn:east> geo:asWKT "POINT(190 10)"^^geo:wktLiteral .
<urn:line> geo:asWKT "LINESTRING(170 20,190 20)"^^geo:wktLiteral .
<urn:over> geo:asWKT "POINT(10 95)"^^geo:wktLiteral ."#;
    let index = GeoIndex::build(&Graph::load_str(turtle, "turtle").unwrap());
    let near = |x: f64, y: f64| -> Vec<String> {
        let found = index.within_distance(Point::new(x, y), 1000.0, None);
        found.iter().map(|(entity, _)| entity.to_string()).collect()
    };
    assert_eq!(near(-170.0, 10.0), ["<urn:east>"]);
    assert_eq!(near(190.0, 10.0), ["<urn:east>"]);
    assert_eq!(near(-170.0, 20.0), ["<urn:line>"]);
    assert_eq!(near(-170.0, 85.0), ["<urn:over>"]);
    assert_eq!(near(10.0, 95.0), ["<urn:over>"]);
}

#[test]
fn the_index_finds_places_near_a_line_over_the_date_line() {
    // Neither place is near an end of the line, and the second is also north of the box
    // around both ends.
    for (line, place, radius) in [
        ("LINESTRING(160 0,-160 0)", Point::new(180.0, 5.0), 600e3),
        ("LINESTRING(170 60,-170 60)", Point::new(180.0, 62.0), 200e3),
    ] {
        let turtle = format!(
            "<urn:a> <http://www.opengis.net/ont/geosparql#asWKT> \
             \"{line}\"^^<http://www.opengis.net/ont/geosparql#wktLiteral> ."
        );
        let index = GeoIndex::build(&Graph::load_str(&turtle, "turtle").unwrap());
        assert!(geof::distance_meters(&place.into(), &wkt(line)).unwrap() < radius);
        assert_eq!(
            index.within_distance(place, radius, None).len(),
            1,
            "{line}"
        );
    }
}
