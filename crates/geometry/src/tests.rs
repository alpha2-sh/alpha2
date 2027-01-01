use crate::query::{
    hit_test, hit_test_all, nearest_point, path_lengths, resample_path, shape_bounds, trim_path,
};
use crate::trim::{Measured, TrimSpan, subpaths, trim_together};
use crate::{
    CanvasSize, DashBudget, EvaluatedGeometry, EvaluatedItem, EvaluatedPath, EvaluatedSubpath,
    EvaluatedTransform, EvaluatedVertex, VectorOp, affine, arclen, build_scene, shapes, spatial,
};
use alpha2_model::{FillRule, LineCap, LineJoin, Paint, PolystarKind, Rgba, TrimMode};
use kurbo::{Affine, BezPath, ParamCurve, PathEl, Point, Vec2};
use std::sync::Arc;

const SQUARE: CanvasSize = CanvasSize::new(100, 100);

fn red() -> Paint {
    Paint::Solid {
        color: Rgba::new(1.0, 0.0, 0.0, 1.0),
    }
}

fn fill() -> EvaluatedItem {
    EvaluatedItem::Fill {
        paint: red(),
        opacity: 1.0,
        rule: FillRule::Nonzero,
    }
}

fn stroke(width: f64) -> EvaluatedItem {
    EvaluatedItem::Stroke {
        paint: red(),
        width,
        opacity: 1.0,
        join: LineJoin::Miter,
        miter_limit: 4.0,
        cap: LineCap::Butt,
        dash: Vec::new(),
        dash_offset: 0.0,
    }
}

fn rectangle(cx: f64, cy: f64, w: f64, h: f64) -> EvaluatedItem {
    EvaluatedItem::Geometry(EvaluatedGeometry::Rectangle {
        center: Point::new(cx, cy),
        size: Vec2::new(w, h),
        corner_radius: 0.0,
        rotation_degrees: 0.0,
    })
}

fn points(path: &BezPath) -> Vec<Point> {
    path.elements()
        .iter()
        .filter_map(|element| match *element {
            PathEl::MoveTo(p)
            | PathEl::LineTo(p)
            | PathEl::CurveTo(_, _, p)
            | PathEl::QuadTo(_, p) => Some(p),
            PathEl::ClosePath => None,
        })
        .collect()
}

fn scene_in(
    items: &[EvaluatedItem],
    space: CanvasSize,
    origin: kurbo::Vec2,
    canvas: Option<CanvasSize>,
    dashes: &mut DashBudget,
) -> Vec<VectorOp> {
    crate::build_scene_in(items, space, origin, canvas, dashes, &|| false).expect("never stopped")
}

#[test]
fn a_rectangle_starts_top_right_and_runs_clockwise() {
    let path = shapes::rectangle(Point::new(50.0, 40.0), Vec2::new(20.0, 10.0), 0.0, 0.0);
    assert_eq!(
        points(&path),
        [
            Point::new(60.0, 35.0),
            Point::new(60.0, 45.0),
            Point::new(40.0, 45.0),
            Point::new(40.0, 35.0)
        ]
    );
    // Rounded: below the top-right arc, with the radius capped at half the shorter side.
    let rounded = shapes::rectangle(Point::new(50.0, 40.0), Vec2::new(20.0, 10.0), 9.0, 0.0);
    assert_eq!(points(&rounded)[0], Point::new(60.0, 40.0));
}

#[test]
fn an_ellipse_starts_at_its_top() {
    let path = shapes::ellipse(Point::new(50.0, 50.0), Vec2::new(40.0, 20.0), 0.0);
    assert_eq!(
        points(&path),
        [
            Point::new(50.0, 40.0),
            Point::new(70.0, 50.0),
            Point::new(50.0, 60.0),
            Point::new(30.0, 50.0),
            Point::new(50.0, 40.0)
        ]
    );
}

#[test]
fn rotation_is_clockwise_in_pixel_space() {
    let turned = affine::rotation(90.0) * Point::new(10.0, 0.0);
    assert!((turned.x - 0.0).abs() < 1e-12 && (turned.y - 10.0).abs() < 1e-12);
    // A group placement puts the anchor on the position and scales about it.
    let placed = affine::placement(
        Point::new(50.0, 50.0),
        Point::new(10.0, 10.0),
        Vec2::new(2.0, 2.0),
        0.0,
    );
    assert_eq!(placed * Point::new(10.0, 10.0), Point::new(50.0, 50.0));
    assert_eq!(placed * Point::new(11.0, 10.0), Point::new(52.0, 50.0));
    assert!((affine::max_scale(Affine::scale_non_uniform(3.0, 0.5)) - 3.0).abs() < 1e-12);
}

#[test]
fn a_polystar_has_its_first_point_straight_up() {
    let star = shapes::polystar(&shapes::Polystar {
        star: true,
        center: Point::new(50.0, 50.0),
        points: 5.9,
        outer_radius: 40.0,
        inner_radius: 20.0,
        outer_roundness: 0.0,
        inner_roundness: 0.0,
        degrees: 0.0,
    });
    let corners = points(&star);
    // Five points (the fraction dropped), ten corners and the closing one.
    assert_eq!(corners.len(), 11);
    assert!((corners[0].x - 50.0).abs() < 1e-9 && (corners[0].y - 10.0).abs() < 1e-9);
    let inner = corners[1];
    assert!((affine::distance(inner, Point::new(50.0, 50.0)) - 20.0).abs() < 1e-9);
}

#[test]
fn a_circle_measures_its_circumference() {
    let circle = shapes::ellipse(Point::new(0.0, 0.0), Vec2::new(200.0, 200.0), 0.0);
    let length: f64 = subpaths(&circle)[0]
        .segments
        .iter()
        .map(arclen::length)
        .sum();
    // The four-cubic circle is within 0.03 percent of the true one.
    let exact = std::f64::consts::TAU * 100.0;
    assert!((length - exact).abs() / exact < 3e-4, "{length}");
}

#[test]
fn an_arc_length_inverts() {
    let circle = shapes::ellipse(Point::new(0.0, 0.0), Vec2::new(200.0, 200.0), 0.0);
    let segment = subpaths(&circle)[0].segments[0];
    let total = arclen::length(&segment);
    for fraction in [0.1, 0.5, 0.9] {
        let t = arclen::parameter_at(&segment, total * fraction, total);
        let run = arclen::length_between(&segment, 0.0, t);
        assert!(
            (run - total * fraction).abs() <= arclen::ACCURACY,
            "{fraction}"
        );
    }
}

fn measured(path: &BezPath) -> Vec<Measured> {
    subpaths(path)
        .into_iter()
        .map(|subpath| Measured {
            subpath,
            measure: Affine::IDENTITY,
        })
        .collect()
}

fn line(x0: f64, x1: f64) -> BezPath {
    let mut path = BezPath::new();
    path.move_to((x0, 0.0));
    path.line_to((x1, 0.0));
    path
}

#[test]
fn trimming_together_spans_every_subpath_in_order() {
    let mut path = line(0.0, 100.0);
    path.extend(line(200.0, 300.0).elements().iter().copied());
    let kept = trim_together(
        &measured(&path),
        TrimSpan {
            start: 0.25,
            end: 0.75,
            offset: 0.0,
        },
    );
    // Half of 200 total, from 50 to 150: the end of the first line, the start of the second.
    assert_eq!(kept.len(), 2);
    assert_eq!(kept[0].0, 0);
    assert_eq!(kept[0].1.segments[0].start(), Point::new(50.0, 0.0));
    assert_eq!(kept[1].0, 1);
    assert_eq!(kept[1].1.segments[0].end(), Point::new(250.0, 0.0));
}

#[test]
fn crossing_ends_trim_away_everything() {
    let kept = trim_together(
        &measured(&line(0.0, 100.0)),
        TrimSpan {
            start: 0.6,
            end: 0.4,
            offset: 0.0,
        },
    );
    assert_eq!(kept.len(), 0);
}

#[test]
fn an_offset_wraps_around_a_closed_path_as_one_piece() {
    let square = shapes::rectangle(Point::new(50.0, 50.0), Vec2::new(40.0, 40.0), 0.0, 0.0);
    let kept = trim_together(
        &measured(&square),
        TrimSpan {
            start: 0.0,
            end: 0.5,
            offset: 0.875,
        },
    );
    // From 7/8 round to 3/8 wraps past the start and yields one piece.
    assert_eq!(kept.len(), 1);
    let piece = &kept[0].1;
    let start = piece.segments[0].start();
    let end = piece.segments.last().expect("segments").end();
    assert!(
        (start.x - 50.0).abs() < 1e-6 && (start.y - 30.0).abs() < 1e-6,
        "{start:?}"
    );
    assert!(
        (end.x - 50.0).abs() < 1e-6 && (end.y - 70.0).abs() < 1e-6,
        "{end:?}"
    );
    let length: f64 = piece.segments.iter().map(arclen::length).sum();
    assert!((length - 80.0).abs() < 1e-6);
}

#[test]
fn trimming_individually_cuts_each_subpath_alone() {
    let mut path = line(0.0, 100.0);
    path.extend(line(200.0, 220.0).elements().iter().copied());
    let kept = crate::trim::trim_individually(
        &measured(&path),
        TrimSpan {
            start: 0.0,
            end: 0.5,
            offset: 0.0,
        },
    );
    assert_eq!(kept.len(), 2);
    assert_eq!(kept[0].1.segments[0].end(), Point::new(50.0, 0.0));
    assert_eq!(kept[1].1.segments[0].end(), Point::new(210.0, 0.0));
}

#[test]
fn a_span_ending_on_a_segment_boundary_leaves_no_sliver_to_stroke() {
    // Two quarters of the rotated ellipse sum to just under half its length; the 3e-14 sliver of
    // the third must not put NaN in the stroke outline.
    let ellipse = shapes::ellipse(Point::new(256.0, 180.0), Vec2::new(256.0, 108.0), 30.0);
    let kept = trim_together(
        &measured(&ellipse),
        TrimSpan {
            start: 0.0,
            end: 0.5,
            offset: 0.0,
        },
    );
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].1.segments.len(), 2);
    let mut piece = BezPath::new();
    crate::trim::append(&mut piece, &kept[0].1);
    let style = crate::StrokeStyle {
        width: 5.4,
        join: LineJoin::Bevel,
        miter_limit: 4.0,
        cap: LineCap::Square,
        dash: Vec::new(),
        dash_offset: 0.0,
    };
    let outline = crate::stroke_outline(
        &piece,
        &style,
        Affine::IDENTITY,
        &mut crate::DashBudget::default(),
    )
    .path;
    assert!(
        outline
            .elements()
            .iter()
            .all(|element| element.end_point().is_none_or(Point::is_finite)),
        "{outline:?}"
    );
}

#[test]
fn spatial_motion_is_constant_speed_along_the_curve() {
    let (from, to) = (Point::new(0.0, 0.0), Point::new(100.0, 0.0));
    let (out_tangent, in_tangent) = (Vec2::new(0.0, -60.0), Vec2::new(0.0, -60.0));
    let quarter = spatial::point_along(from, out_tangent, in_tangent, to, 0.25);
    let half = spatial::point_along(from, out_tangent, in_tangent, to, 0.5);
    // Symmetric, so halfway along the length is the curve's middle.
    assert!((half.x - 50.0).abs() < 1e-3, "{half:?}");
    assert!(half.y < -40.0);
    assert!(quarter.x < half.x);
    // Past the end it continues along the end tangent: straight down here.
    let past = spatial::point_along(from, out_tangent, in_tangent, to, 1.1);
    assert!((past.x - 100.0).abs() < 1e-9 && past.y > 0.0, "{past:?}");
    // Without tangents it is a straight line.
    let straight = spatial::point_along(from, Vec2::ZERO, Vec2::ZERO, to, 0.3);
    assert!((straight.x - 30.0).abs() < 1e-3 && straight.y.abs() < 1e-9);
}

#[test]
fn a_paint_paints_only_the_geometry_before_it_and_earlier_paints_are_on_top() {
    let items = [
        rectangle(0.25, 0.5, 0.2, 0.2),
        stroke(0.01),
        rectangle(0.75, 0.5, 0.2, 0.2),
        fill(),
    ];
    let scene = build_scene(&items, SQUARE);
    // Back first: the fill (listed last, of both rectangles), then the stroke (of the first).
    assert_eq!(scene.ops.len(), 2);
    let VectorOp::Fill {
        bounds: fill_bounds,
        ..
    } = &scene.ops[0]
    else {
        panic!("fill first");
    };
    let VectorOp::Fill {
        bounds: stroke_bounds,
        ..
    } = &scene.ops[1]
    else {
        panic!("stroke second");
    };
    assert!(fill_bounds.x1 > 80, "fills both: {fill_bounds:?}");
    assert!(
        stroke_bounds.x1 < 50,
        "strokes the first only: {stroke_bounds:?}"
    );
}

#[test]
fn a_nested_group_lends_its_geometry_to_later_paints_and_keeps_its_transform() {
    let group = EvaluatedItem::Group {
        items: Arc::from(vec![rectangle(0.0, 0.0, 0.2, 0.2)]),
        transform: EvaluatedTransform {
            position: Point::new(0.5, 0.5),
            ..EvaluatedTransform::default()
        },
    };
    let scene = build_scene(&[group, fill()], SQUARE);
    let VectorOp::Fill { bounds, .. } = &scene.ops[0] else {
        panic!("one fill");
    };
    assert_eq!(*bounds, crate::IRect::new(39, 39, 61, 61));
}

#[test]
fn a_faded_group_draws_in_a_layer_of_its_items() {
    let group = EvaluatedItem::Group {
        items: Arc::from(vec![rectangle(0.5, 0.5, 0.2, 0.2), fill(), stroke(0.02)]),
        transform: EvaluatedTransform {
            opacity: 0.5,
            ..EvaluatedTransform::default()
        },
    };
    let scene = build_scene(&[group], SQUARE);
    assert!(
        matches!(scene.ops[0], VectorOp::PushLayer { opacity, .. } if (opacity - 0.5).abs() < f32::EPSILON)
    );
    assert!(matches!(scene.ops[3], VectorOp::PopLayer));
    assert_eq!(scene.fill_count(), 2);
    // An invisible group draws nothing; an opaque one draws without a layer.
    let hidden = EvaluatedItem::Group {
        items: Arc::from(vec![rectangle(0.5, 0.5, 0.2, 0.2), fill()]),
        transform: EvaluatedTransform {
            opacity: 0.0,
            ..EvaluatedTransform::default()
        },
    };
    assert_eq!(build_scene(&[hidden], SQUARE).ops.len(), 0);
}

#[test]
fn a_scene_key_changes_with_what_it_draws_and_its_size() {
    let items = [rectangle(0.5, 0.5, 0.2, 0.2), fill()];
    let key = build_scene(&items, SQUARE).key;
    assert_eq!(key, build_scene(&items, SQUARE).key);
    assert_ne!(key, build_scene(&items, CanvasSize::new(100, 101)).key);
    let moved = [rectangle(0.5, 0.51, 0.2, 0.2), fill()];
    assert_ne!(key, build_scene(&moved, SQUARE).key);
}

#[test]
fn a_scaled_group_scales_its_stroke_width() {
    let group = |scale: f64| EvaluatedItem::Group {
        items: Arc::from(vec![rectangle(0.0, 0.0, 0.2, 0.2), stroke(0.02)]),
        transform: EvaluatedTransform {
            position: Point::new(0.5, 0.5),
            scale: Vec2::new(scale, scale),
            ..EvaluatedTransform::default()
        },
    };
    let bounds = |scale| match &build_scene(&[group(scale)], SQUARE).ops[0] {
        VectorOp::Fill { path, .. } => kurbo::Shape::bounding_box(&***path),
        _ => panic!("a fill"),
    };
    // Unscaled: 20 px square, 2 px stroke; doubled: 40 px, 4 px.
    assert!((bounds(1.0).width() - 22.0).abs() < 0.01);
    assert!((bounds(2.0).width() - 44.0).abs() < 0.01);
}

fn line_path(points: &[(f64, f64)], closed: bool) -> EvaluatedPath {
    EvaluatedPath {
        subpaths: vec![EvaluatedSubpath {
            closed,
            vertices: points
                .iter()
                .map(|(x, y)| EvaluatedVertex {
                    point: Point::new(*x, *y),
                    ..EvaluatedVertex::default()
                })
                .collect(),
        }],
    }
}

#[test]
fn queries_answer_in_normalized_coordinates_and_pixels() {
    let path = line_path(&[(0.1, 0.5), (0.9, 0.5)], false);
    assert_eq!(path_lengths(&path, SQUARE), [80.0]);
    let nearest = nearest_point(&path, SQUARE, Point::new(0.3, 0.4)).expect("a point");
    assert_eq!((nearest.subpath, nearest.segment), (0, 0));
    assert!((nearest.point.x - 0.3).abs() < 1e-6 && (nearest.distance - 10.0).abs() < 1e-6);
    let trimmed = trim_path(&path, SQUARE, 0.25, 0.75, 0.0);
    let vertices = &trimmed.subpaths[0].vertices;
    assert!((vertices[0].point.x - 0.3).abs() < 1e-9 && (vertices[1].point.x - 0.7).abs() < 1e-9);
    let resampled = resample_path(&path, SQUARE, &[5]);
    let xs: Vec<f64> = resampled.subpaths[0]
        .vertices
        .iter()
        .map(|vertex| (vertex.point.x * 1e6).round() / 1e6)
        .collect();
    assert_eq!(xs, [0.1, 0.3, 0.5, 0.7, 0.9]);
}

#[test]
fn all_hits_are_the_paints_under_the_point_from_front_to_back() {
    let filled = |cx: f64| vec![rectangle(cx, 0.5, 0.4, 0.4), stroke(0.04), fill()];
    let group = |items: Vec<EvaluatedItem>, opacity: f64| EvaluatedItem::Group {
        items: Arc::from(items),
        transform: EvaluatedTransform {
            opacity,
            ..EvaluatedTransform::default()
        },
    };
    let items = [
        group(filled(0.6), 0.5),
        group(filled(0.4), 1.0),
        rectangle(0.5, 0.5, 1.0, 1.0),
        fill(),
    ];
    let at = |x: f64| hit_test_all(&items, SQUARE, Point::new(x, 0.5));
    assert_eq!(
        at(0.5),
        ["items[0].items[2]", "items[1].items[2]", "items[3]"]
    );
    let on_the_front_stroke = at(0.41);
    assert_eq!(
        on_the_front_stroke,
        [
            "items[0].items[1]",
            "items[0].items[2]",
            "items[1].items[2]",
            "items[3]"
        ]
    );
    assert_eq!(at(0.3), ["items[1].items[2]", "items[3]"]);
    assert_eq!(at(0.05), ["items[3]"]);
    assert_eq!(at(1.5), Vec::<String>::new());
}

#[test]
fn the_first_of_all_hits_is_the_hit_and_no_paint_is_listed_twice() {
    let mut hidden = 0;
    for (name, items) in crate::parity::tree_scenes() {
        let size = CanvasSize::new(320, 180);
        for (x, y) in (0..=24).flat_map(|x| (0..=24).map(move |y| (x, y))) {
            let point = Point::new(f64::from(x) / 24.0, f64::from(y) / 24.0);
            let all = hit_test_all(&items, size, point);
            assert_eq!(
                all.first(),
                hit_test(&items, size, point).as_ref(),
                "{name} at {point:?}"
            );
            let distinct = all.iter().collect::<std::collections::HashSet<_>>();
            assert_eq!(distinct.len(), all.len(), "{name} at {point:?}: {all:?}");
            hidden += all.len().saturating_sub(1);
        }
    }
    assert!(hidden > 0);
}

#[test]
fn a_hit_finds_the_front_paint_by_its_rule_and_a_stroke_by_its_width() {
    let ring = EvaluatedItem::Geometry(EvaluatedGeometry::Path(Arc::new(EvaluatedPath {
        subpaths: vec![
            line_path(&[(0.2, 0.2), (0.8, 0.2), (0.8, 0.8), (0.2, 0.8)], true).subpaths[0].clone(),
            line_path(&[(0.4, 0.4), (0.6, 0.4), (0.6, 0.6), (0.4, 0.6)], true).subpaths[0].clone(),
        ],
    })));
    let items = [
        ring,
        stroke(0.04),
        EvaluatedItem::Fill {
            paint: red(),
            opacity: 1.0,
            rule: FillRule::Evenodd,
        },
    ];
    // On the outer edge: the stroke, listed first, is in front.
    assert_eq!(
        hit_test(&items, SQUARE, Point::new(0.2, 0.5)).as_deref(),
        Some("items[1]")
    );
    assert_eq!(
        hit_test(&items, SQUARE, Point::new(0.3, 0.5)).as_deref(),
        Some("items[2]")
    );
    // The even-odd hole, inside the inner square but off its stroke.
    assert_eq!(hit_test(&items, SQUARE, Point::new(0.5, 0.5)), None);
    assert_eq!(hit_test(&items, SQUARE, Point::new(0.05, 0.05)), None);
    let bounds = shape_bounds(&items, SQUARE);
    assert_eq!(bounds[0].0, "items[0]");
    let rect = bounds[0].1.expect("geometry has bounds");
    assert!((rect.x0 - 0.2).abs() < 1e-9 && (rect.x1 - 0.8).abs() < 1e-9);
    let stroked = bounds[1].1.expect("a stroke has bounds");
    assert!(stroked.x0 < 0.2 && stroked.x1 > 0.8);
}

#[test]
fn a_trim_item_cuts_the_geometry_before_it() {
    let items = [
        EvaluatedItem::Geometry(EvaluatedGeometry::Path(Arc::new(line_path(
            &[(0.1, 0.5), (0.9, 0.5)],
            false,
        )))),
        EvaluatedItem::Trim {
            start: 0.0,
            end: 0.5,
            offset: 0.0,
            mode: TrimMode::Together,
        },
        stroke(0.02),
    ];
    let scene = build_scene(&items, SQUARE);
    let VectorOp::Fill { path, .. } = &scene.ops[0] else {
        panic!("a stroke");
    };
    let bounds = kurbo::Shape::bounding_box(&***path);
    assert!(
        (bounds.x0 - 10.0).abs() < 1e-6 && (bounds.x1 - 50.0).abs() < 1e-6,
        "{bounds:?}"
    );
}

#[test]
fn polystar_kind_and_paths_build_without_panicking_at_the_limits() {
    for kind in [PolystarKind::Star, PolystarKind::Polygon] {
        let geometry = EvaluatedGeometry::Polystar {
            kind,
            center: Point::new(0.5, 0.5),
            points: f64::from(alpha2_model::MAX_POLYSTAR_POINTS),
            outer_radius: 0.4,
            inner_radius: 0.2,
            outer_roundness: 1.0,
            inner_roundness: 1.0,
            rotation_degrees: 33.0,
        };
        let scene = build_scene(&[EvaluatedItem::Geometry(geometry), fill()], SQUARE);
        assert_eq!(scene.fill_count(), 1);
    }
}

/// Whether another crate in the build enabled kurbo's `std`, switching it to platform math.
fn kurbo_has_std() -> bool {
    // `BezPath::to_svg` exists only with `std` and shadows this trait's method, which returns `()`.
    #[allow(dead_code)]
    trait WithoutStd {
        fn to_svg(&self) {}
    }
    impl WithoutStd for BezPath {}
    let svg: &dyn std::any::Any = &BezPath::new().to_svg();
    svg.is::<String>()
}

/// Drops the outline and scene-key hashes, which only libm's math pins.
fn without_float_bits(golden: &mut serde_json::Value) {
    for list in ["coverage", "trees"] {
        for row in golden[list].as_array_mut().expect("rows") {
            let row = row.as_object_mut().expect("a row");
            row.remove("outline");
            row.remove("key");
        }
    }
}

/// Re-pin with `ALPHA2_UPDATE_GOLDENS=1 cargo test -p alpha2-geometry`. The wasm build is checked
/// against the same file by `npm run test:wasm-parity`.
#[test]
fn coverage_and_outlines_match_the_pinned_hashes() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/vector_coverage.json"
    );
    let text = crate::parity::golden_json();
    let update =
        std::env::var_os("ALPHA2_UPDATE_GOLDENS").as_deref() == Some(std::ffi::OsStr::new("1"));
    if update {
        assert!(
            !kurbo_has_std(),
            "kurbo has `std` here, so its outlines are not libm's: re-pin with `cargo test -p alpha2-geometry`"
        );
        std::fs::write(path, &text).expect("write the golden");
        return;
    }
    let mut actual: serde_json::Value = serde_json::from_str(&text).expect("JSON");
    let mut pinned: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("golden")).expect("JSON");
    if kurbo_has_std() {
        without_float_bits(&mut actual);
        without_float_bits(&mut pinned);
    }
    assert_eq!(actual, pinned);
}

#[test]
fn a_scene_in_a_box_is_the_canvas_scene_moved_there_with_its_paints() {
    let items = [
        rectangle(0.5, 0.5, 0.5, 0.25),
        fill(),
        EvaluatedItem::Geometry(EvaluatedGeometry::Ellipse {
            center: Point::new(0.25, 0.75),
            size: Vec2::new(0.2, 0.2),
            rotation_degrees: 0.0,
        }),
        stroke(0.05),
    ];
    let space = CanvasSize::new(40, 30);
    let alone = build_scene(&items, space);
    let canvas = CanvasSize::new(200, 100);
    let moved = scene_in(
        &items,
        space,
        Vec2::new(70.0, 20.0),
        Some(canvas),
        &mut crate::DashBudget::default(),
    );
    assert_eq!(moved.len(), alone.ops.len());
    for (moved, alone) in moved.iter().zip(&alone.ops) {
        let (
            VectorOp::Fill {
                path: moved_path,
                paint: moved_paint,
                bounds: moved_bounds,
                ..
            },
            VectorOp::Fill {
                path,
                paint,
                bounds,
                ..
            },
        ) = (moved, alone)
        else {
            panic!("fills");
        };
        assert_eq!(
            **moved_path,
            (Affine::translate((70.0, 20.0)) * (***path).clone()).into()
        );
        assert_eq!(moved_paint.space, [40.0, 30.0]);
        assert_eq!(paint.space, [40.0, 30.0]);
        assert_eq!(
            moved_paint.inverse,
            paint.inverse * Affine::translate((-70.0, -20.0))
        );
        assert_eq!(
            (moved_bounds.x0, moved_bounds.y0),
            (bounds.x0 + 70, bounds.y0 + 20)
        );
    }
    // Clipped to the canvas, not the box: a scene past the canvas edge covers no more of it.
    let past = scene_in(
        &items,
        space,
        Vec2::new(190.0, 90.0),
        Some(canvas),
        &mut crate::DashBudget::default(),
    );
    for op in &past {
        if let VectorOp::Fill { bounds, .. } = op {
            assert!(bounds.x1 <= 200 && bounds.y1 <= 100, "{bounds:?}");
        }
    }
}

#[test]
fn whole_ops_placed_on_a_canvas_are_the_scene_built_there() {
    let faded = EvaluatedItem::Group {
        items: Arc::from(vec![rectangle(0.2, 0.3, 0.3, 0.3), fill(), stroke(0.05)]),
        transform: EvaluatedTransform {
            opacity: 0.5,
            ..EvaluatedTransform::default()
        },
    };
    let items = [rectangle(0.5, 0.5, 0.5, 0.25), fill(), faded];
    let space = CanvasSize::new(64, 32);
    let canvas = CanvasSize::new(200, 100);
    let build = |origin: Vec2, canvas: Option<CanvasSize>| {
        scene_in(
            &items,
            space,
            origin,
            canvas,
            &mut crate::DashBudget::default(),
        )
    };
    for origin in [
        Vec2::ZERO,
        Vec2::new(70.0, 20.0),
        Vec2::new(-20.0, 80.0),
        Vec2::new(500.0, 0.0),
    ] {
        let there = build(origin, Some(canvas));
        let placed = crate::place_ops(build(origin, None), Affine::IDENTITY, canvas);
        assert_eq!(placed, there, "at {origin:?}");
        let moved = crate::place_ops(build(Vec2::ZERO, None), Affine::translate(origin), canvas);
        assert_eq!(moved, there, "moved to {origin:?}");
    }
    let flat = Affine::scale_non_uniform(0.0, 1.0);
    assert_eq!(crate::place_ops(build(Vec2::ZERO, None), flat, canvas), []);
}

#[test]
fn slow_motion_along_a_curve_moves_by_the_wanted_distance_every_frame() {
    use kurbo::{CubicBez, ParamCurveDeriv, PathSeg};
    let aspect = 16.0 / 9.0;
    // Normalized coordinates as positions are sampled: x scaled by the aspect, y in heights.
    let from = Point::new(0.2 * aspect, 0.7);
    let to = Point::new(0.8 * aspect, 0.4);
    let out_tangent = Vec2::new(0.02 * aspect, -0.5);
    let in_tangent = Vec2::new(-0.35 * aspect, 0.05);
    let curve = CubicBez::new(from, from + out_tangent, to + in_tangent, to);
    let segment = PathSeg::Cubic(curve);
    let total = arclen::length_within(&segment, 0.0, 1.0, 1e-12);
    for height in [1080.0, 2160.0] {
        for (start, per_frame) in [(0.30, 0.1), (0.62, 0.25), (0.45, 1.0)] {
            let step = per_frame / (total * height);
            let mut previous = spatial::point_along(from, out_tangent, in_tangent, to, start);
            for frame in 1..240 {
                let amount = start + step * f64::from(frame);
                let point = spatial::point_along(from, out_tangent, in_tangent, to, amount);
                let moved = (point - previous) * height;
                // A sub-pixel chord equals its arc to far below the allowance.
                assert!(
                    (affine::length(moved) - per_frame).abs() <= 0.01,
                    "{height} px high, {per_frame} px per frame from {start}: frame {frame} moved {} px",
                    affine::length(moved)
                );
                let t = arclen::parameter_within(&segment, amount * total, total, 1e-12);
                assert!(
                    moved.dot(curve.deriv().eval(t).to_vec2()) > 0.0,
                    "frame {frame} steps back"
                );
                previous = point;
            }
        }
    }
}

#[test]
fn a_far_shape_in_a_box_covers_the_canvas_it_covers() {
    // A rectangle centred in its box, zoomed until its device bounds pass the far limit.
    let zoomed = |scale: f64| {
        [EvaluatedItem::Group {
            items: Arc::from(vec![rectangle(0.0, 0.0, 0.5, 0.5), fill()]),
            transform: EvaluatedTransform {
                position: Point::new(0.5, 0.5),
                scale: Vec2::new(scale, scale),
                ..EvaluatedTransform::default()
            },
        }]
    };
    let canvas = CanvasSize::new(200, 100);
    let space = CanvasSize::new(40, 30);
    let probes = [
        (5.0, 5.0),
        (60.0, 30.0),
        (90.0, 35.0),
        (150.0, 80.0),
        (195.0, 95.0),
        (100.0, 90.0),
    ];
    let covered = |ops: &[VectorOp]| {
        let VectorOp::Fill { path, .. } = &ops[0] else {
            panic!("a fill");
        };
        probes.map(|(x, y)| kurbo::Shape::winding(&***path, Point::new(x, y)) != 0)
    };
    for origin in [Vec2::new(70.0, 20.0), Vec2::ZERO] {
        for scale in [4_000.0, 10_000.0] {
            let ops = scene_in(
                &zoomed(scale),
                space,
                origin,
                Some(canvas),
                &mut crate::DashBudget::default(),
            );
            assert_eq!(covered(&ops), [true; 6], "box at {origin:?}, scale {scale}");
        }
    }
    assert_eq!(
        covered(&build_scene(&zoomed(10_000.0), canvas).ops),
        [true; 6]
    );
}

fn quarter_circle() -> Vec<kurbo::PathSeg> {
    // The usual cubic for a quarter of a circle: handles 4/3 * (sqrt(2) - 1) of the radius.
    let handle = 4.0 / 3.0 * (std::f64::consts::SQRT_2 - 1.0);
    vec![kurbo::PathSeg::Cubic(kurbo::CubicBez::new(
        Point::new(0.0, 0.0),
        Point::new(handle, 0.0),
        Point::new(1.0, 1.0 - handle),
        Point::new(1.0, 1.0),
    ))]
}

#[test]
fn a_fraction_along_a_path_is_a_fraction_of_its_length() {
    let bend = vec![
        kurbo::PathSeg::Cubic(kurbo::CubicBez::new(
            Point::new(0.0, 0.0),
            Point::new(0.0, 0.0),
            Point::new(3.0, 0.0),
            Point::new(3.0, 0.0),
        )),
        kurbo::PathSeg::Cubic(kurbo::CubicBez::new(
            Point::new(3.0, 0.0),
            Point::new(3.0, 0.0),
            Point::new(3.0, 1.0),
            Point::new(3.0, 1.0),
        )),
    ];
    let near = |fraction: f64, x: f64, y: f64, direction: (f64, f64)| {
        let (point, heading) = spatial::along_path(&bend, false, fraction);
        assert!(
            (point.x - x).abs() < 1e-6 && (point.y - y).abs() < 1e-6,
            "{fraction}: {point:?}"
        );
        assert!(
            (heading.x - direction.0).abs() < 1e-9 && (heading.y - direction.1).abs() < 1e-9,
            "{fraction}: {heading:?}"
        );
    };
    near(0.0, 0.0, 0.0, (1.0, 0.0));
    near(0.25, 1.0, 0.0, (1.0, 0.0));
    near(0.5, 2.0, 0.0, (1.0, 0.0));
    near(0.875, 3.0, 0.5, (0.0, 1.0));
    near(1.0, 3.0, 1.0, (0.0, 1.0));
    near(-2.0, 0.0, 0.0, (1.0, 0.0));
    near(7.5, 3.0, 1.0, (0.0, 1.0));

    let arc = quarter_circle();
    let mut previous = spatial::along_path(&arc, false, 0.0).0;
    let mut steps = Vec::new();
    for step in 1..=16 {
        let point = spatial::along_path(&arc, false, f64::from(step) / 16.0).0;
        steps.push(crate::affine::length(point - previous));
        previous = point;
    }
    let (least, most) = steps
        .iter()
        .fold((f64::MAX, 0.0_f64), |(least, most), step| {
            (least.min(*step), most.max(*step))
        });
    assert!(
        most - least < 1e-4,
        "equal fractions are equal lengths: {steps:?}"
    );
    let diagonal = std::f64::consts::FRAC_1_SQRT_2;
    for (fraction, direction) in [
        (0.0, Vec2::new(1.0, 0.0)),
        (0.5, Vec2::new(diagonal, diagonal)),
        (1.0, Vec2::new(0.0, 1.0)),
    ] {
        let heading = spatial::along_path(&arc, false, fraction).1;
        assert!(
            crate::affine::length(heading - direction) < 1e-5,
            "{fraction}: {heading:?}"
        );
    }
}

#[test]
fn a_closed_path_wraps_and_an_empty_one_stays_put() {
    let side = |from: (f64, f64), to: (f64, f64)| {
        let (from, to) = (Point::new(from.0, from.1), Point::new(to.0, to.1));
        kurbo::PathSeg::Cubic(kurbo::CubicBez::new(from, from, to, to))
    };
    let square = vec![
        side((0.0, 0.0), (1.0, 0.0)),
        side((1.0, 0.0), (1.0, 1.0)),
        side((1.0, 1.0), (0.0, 1.0)),
        side((0.0, 1.0), (0.0, 0.0)),
    ];
    for (fraction, x, y) in [
        (0.125, 0.5, 0.0),
        (1.125, 0.5, 0.0),
        (-0.875, 0.5, 0.0),
        (0.625, 0.5, 1.0),
        (2.0, 0.0, 0.0),
        (-0.25, 0.0, 1.0),
    ] {
        let point = spatial::along_path(&square, true, fraction).0;
        assert!(
            (point.x - x).abs() < 1e-6 && (point.y - y).abs() < 1e-6,
            "{fraction}: {point:?}"
        );
    }
    let open = spatial::along_path(&square, false, 1.125).0;
    assert!(open.x.abs() < 1e-6 && open.y.abs() < 1e-6, "{open:?}");
    let dot = vec![side((2.0, 3.0), (2.0, 3.0))];
    assert_eq!(
        spatial::along_path(&dot, true, 0.4),
        (Point::new(2.0, 3.0), Vec2::ZERO)
    );
    assert_eq!(
        spatial::along_path(&[], false, 0.4),
        (Point::ZERO, Vec2::ZERO)
    );
    assert_eq!(
        spatial::along_path(&square, true, f64::NAN).0,
        Point::new(0.0, 0.0)
    );
}

#[test]
fn a_segments_direction_is_its_tangent_or_its_chord() {
    let (from, to) = (Point::new(0.0, 0.0), Point::new(4.0, 0.0));
    let straight = spatial::direction_along(from, Vec2::ZERO, Vec2::ZERO, to, 0.3);
    assert_eq!(straight, Some(Vec2::new(1.0, 0.0)));
    let arched = |amount: f64| {
        spatial::direction_along(from, Vec2::new(0.0, -2.0), Vec2::new(0.0, -2.0), to, amount)
            .expect("a segment with length")
    };
    assert!(crate::affine::length(arched(0.0) - Vec2::new(0.0, -1.0)) < 1e-9);
    assert!(crate::affine::length(arched(0.5) - Vec2::new(1.0, 0.0)) < 1e-6);
    assert!(crate::affine::length(arched(1.0) - Vec2::new(0.0, 1.0)) < 1e-9);
    assert!(
        crate::affine::length(arched(-3.0) - arched(0.0)) < 1e-12,
        "an amount is clamped"
    );
    assert!(crate::affine::length(arched(9.0) - arched(1.0)) < 1e-12);
    assert_eq!(
        spatial::direction_along(from, Vec2::ZERO, Vec2::ZERO, from, 0.5),
        None
    );
}

#[test]
fn a_one_vertex_subpath_is_a_point_and_an_empty_one_is_skipped() {
    let mut path = line_path(&[(0.2, 0.4)], false);
    path.subpaths.insert(
        0,
        EvaluatedSubpath {
            closed: false,
            vertices: Vec::new(),
        },
    );
    let nearest = nearest_point(&path, SQUARE, Point::new(0.5, 0.4)).expect("a point");
    assert_eq!((nearest.subpath, nearest.segment, nearest.t), (1, 0, 0.0));
    assert!((nearest.point.x - 0.2).abs() < 1e-9 && (nearest.point.y - 0.4).abs() < 1e-9);
    path.subpaths.remove(1);
    assert_eq!(nearest_point(&path, SQUARE, Point::new(0.5, 0.4)), None);
}

fn dashed_line(repeats: f64, strokes: usize) -> (Vec<EvaluatedItem>, CanvasSize) {
    let size = CanvasSize::new(1920, 1080);
    let line = line_path(&[(0.005, 0.5), (0.995, 0.5)], false);
    let mut items = vec![EvaluatedItem::Geometry(EvaluatedGeometry::Path(Arc::new(
        line,
    )))];
    let entry = 0.99 * 1920.0 / repeats / 16.0 / size.unit();
    items.extend((0..strokes).map(|_| {
        let mut item = stroke(0.002);
        if let EvaluatedItem::Stroke { dash, .. } = &mut item {
            *dash = vec![entry; 16];
        }
        item
    }));
    (items, size)
}

fn elements(scene: &crate::VectorScene) -> usize {
    scene
        .ops
        .iter()
        .map(|op| match op {
            VectorOp::Fill { path, .. } => path.elements().len(),
            _ => 0,
        })
        .sum()
}

#[test]
fn dashes_below_a_pixel_are_bounded_by_what_a_frame_shows() {
    let (items, size) = dashed_line(16_000.0, 1);
    let built = elements(&build_scene(&items, size));
    assert!(built <= 100, "{built} path elements for one stroke");
}

#[test]
fn a_scene_draws_a_bounded_number_of_dashes() {
    let one = {
        let (items, size) = dashed_line(125.0, 1);
        elements(&build_scene(&items, size))
    };
    assert!(one >= 1_000 * 4, "1,000 dashes are {one} path elements");
    let (items, size) = dashed_line(125.0, 300);
    let scene = build_scene(&items, size);
    let built = elements(&scene);
    assert!(
        (190 * one..=205 * one).contains(&built),
        "300 strokes of 1,000 dashes are {built} path elements, one is {one}"
    );
    assert_eq!(scene.ops.len(), 300, "a stroke past the limit is drawn");
}

#[test]
fn a_pattern_too_fine_to_draw_keeps_the_mean_coverage_of_its_dashes() {
    let mean = |cap: LineCap, pattern: f64| {
        let style = crate::StrokeStyle {
            width: pattern / 6.0,
            join: LineJoin::Miter,
            miter_limit: 4.0,
            cap,
            dash: vec![pattern / 3.0, pattern * 2.0 / 3.0],
            dash_offset: 0.0,
        };
        let mut line = BezPath::new();
        line.move_to((8.0, 8.0));
        line.line_to((248.0, 8.0));
        let outline = crate::stroke_outline(
            &line,
            &style,
            Affine::IDENTITY,
            &mut crate::DashBudget::default(),
        );
        let area = kurbo::Shape::area(&outline.path).abs();
        (
            outline.path.elements().len(),
            area * outline.coverage / (240.0 * style.width),
        )
    };
    for cap in [LineCap::Butt, LineCap::Round, LineCap::Square] {
        let (dashed_elements, dashed) = mean(cap, 0.6);
        let (even_elements, even) = mean(cap, 0.4);
        assert!(dashed_elements > 1_000 && even_elements < 100);
        assert!(
            (dashed - even).abs() < 0.03 && (0.3..0.6).contains(&even),
            "{cap:?}: {dashed} dashed, {even} even"
        );
    }
}

fn dot_centers(path: &BezPath, style: &crate::StrokeStyle, to_device: Affine) -> Vec<Point> {
    let outline = crate::stroke_outline(path, style, to_device, &mut DashBudget::default());
    assert_eq!(outline.coverage.to_bits(), 1.0_f64.to_bits());
    let mut dots = Vec::<BezPath>::new();
    for element in outline.path.elements() {
        if matches!(element, PathEl::MoveTo(_)) {
            dots.push(BezPath::new());
        }
        dots.last_mut().expect("a start").push(*element);
    }
    let mut centers = dots
        .iter()
        .map(|dot| kurbo::Shape::bounding_box(dot).center())
        .collect::<Vec<_>>();
    centers.sort_by(|a, b| a.x.total_cmp(&b.x));
    centers
}

fn dotted(cap: LineCap, dash: Vec<f64>, dash_offset: f64) -> crate::StrokeStyle {
    crate::StrokeStyle {
        width: 18.0,
        join: LineJoin::Miter,
        miter_limit: 4.0,
        cap,
        dash,
        dash_offset,
    }
}

fn horizontal_line(length: f64) -> BezPath {
    let mut line = BezPath::new();
    line.move_to((32.0, 180.0));
    line.line_to((32.0 + length, 180.0));
    line
}

#[test]
fn every_dash_of_no_length_draws_its_dot() {
    let line = horizontal_line(575.0);
    for cap in [LineCap::Round, LineCap::Square] {
        for step in 0..12 {
            let offset = 3.0 * f64::from(step);
            let dots = dot_centers(
                &line,
                &dotted(cap, vec![0.0, 36.0], offset),
                Affine::IDENTITY,
            );
            let first = if step == 0 { 0.0 } else { 36.0 - offset };
            let wanted = (0..16)
                .map(|index| first + 36.0 * f64::from(index))
                .filter(|place| *place <= 575.0)
                .collect::<Vec<_>>();
            assert_eq!(dots.len(), wanted.len(), "{cap:?}, offset {offset}");
            for (dot, wanted) in dots.iter().zip(wanted) {
                assert!(
                    (dot.x - 32.0 - wanted).abs() < 0.01,
                    "{cap:?}, {offset}: {dots:?}"
                );
            }
        }
        let uneven = dotted(cap, vec![0.0, 20.0, 10.0, 20.0], 0.0);
        let places = dot_centers(&line, &uneven, Affine::IDENTITY)
            .iter()
            .take(4)
            .map(|dot| (dot.x - 32.0).round())
            .collect::<Vec<_>>();
        assert_eq!(places, [0.0, 25.0, 50.0, 75.0], "{cap:?}");
    }
}

#[test]
fn a_dotted_circle_keeps_every_dot_at_any_scale() {
    for (radius, scale) in [(100.0, 1.0), (0.1, 1_000.0), (20_000.0, 0.005)] {
        let circle = kurbo::Shape::to_path(&kurbo::Circle::new((0.0, 0.0), radius), 1e-9 * radius);
        let around = std::f64::consts::TAU * radius;
        let style = crate::StrokeStyle {
            width: 10.0 / scale,
            ..dotted(LineCap::Round, vec![0.0, around / 20.5], 0.0)
        };
        let dots = dot_centers(&circle, &style, Affine::scale(scale));
        assert_eq!(dots.len(), 21, "radius {radius}");
        for (index, dot) in dots.iter().enumerate() {
            assert!(
                (crate::affine::length(dot.to_vec2()) - 100.0).abs() < 0.05,
                "{index}: {dot:?}"
            );
        }
    }
}

#[test]
fn a_dash_of_no_length_changes_no_other_stroke() {
    let line = horizontal_line(575.0);
    let outline = |cap, dash: Vec<f64>| {
        let style = dotted(cap, dash, 0.0);
        crate::stroke_outline(&line, &style, Affine::IDENTITY, &mut DashBudget::default()).path
    };
    let kurbo_outline = |dash: &[f64]| {
        let stroke = kurbo::Stroke::new(18.0)
            .with_miter_limit(4.0)
            .with_join(kurbo::Join::Miter)
            .with_caps(kurbo::Cap::Round)
            .with_dashes(0.0, dash);
        kurbo::stroke(line.iter(), &stroke, &kurbo::StrokeOpts::default(), 0.05)
    };
    let butt = outline(LineCap::Butt, vec![0.0, 36.0]);
    assert!(kurbo::Shape::area(&butt).abs() < 1e-9);
    assert_eq!(
        outline(LineCap::Round, vec![0.05, 36.0]),
        kurbo_outline(&[0.05, 36.0])
    );
    assert_eq!(
        outline(LineCap::Round, vec![0.0, 0.0]),
        outline(LineCap::Round, Vec::new())
    );
}

#[test]
fn an_even_stroke_takes_no_dashes_from_the_picture() {
    let (mut items, size) = dashed_line(16_000.0, 300);
    let (dashed, _) = dashed_line(125.0, 1);
    items.extend(dashed.into_iter().skip(1));
    let scene = build_scene(&items, size);
    assert!(
        elements(&scene) >= 1_000 * 4,
        "the visible pattern is still dashed"
    );
}

#[test]
fn a_shared_measure_reads_the_same_bits() {
    let mut path = quarter_circle();
    let end = kurbo::ParamCurve::eval(path.last().expect("a segment"), 1.0);
    path.push(kurbo::PathSeg::Cubic(kurbo::CubicBez::new(
        end, end, end, end,
    )));
    path.push(kurbo::PathSeg::Cubic(kurbo::CubicBez::new(
        end,
        end + Vec2::new(0.7, -1.1),
        end + Vec2::new(-0.4, 0.9),
        end + Vec2::new(1.3, 0.2),
    )));
    let bits = |(point, direction): (Point, Vec2)| {
        [point.x, point.y, direction.x, direction.y].map(f64::to_bits)
    };
    for closed in [false, true] {
        let shared = spatial::PathMeasure::new(path.clone(), closed);
        for step in -100..900 {
            let fraction = f64::from(step) / 800.0;
            assert_eq!(
                bits(shared.at(fraction)),
                bits(spatial::along_path(&path, closed, fraction)),
                "{fraction}"
            );
        }
    }
}

fn outline(count: usize) -> EvaluatedPath {
    #[allow(clippy::cast_precision_loss)]
    let at = |index: usize| {
        let angle = (index % count) as f64 / count as f64 * std::f64::consts::TAU;
        let radius = 0.3 + 0.03 * libm::sin(angle * 23.0) + 0.01 * libm::sin(angle * 101.0);
        Point::new(
            0.5 + radius * libm::cos(angle) * 0.6,
            0.5 + radius * libm::sin(angle),
        )
    };
    let mut path = line_path(&[(0.0, 0.0), (1.0, 1.0)], true);
    path.subpaths[0].vertices = (0..count)
        .map(|index| {
            let tangent = (at(index + 1) - at(index + count - 1)) / 6.0;
            EvaluatedVertex {
                point: at(index),
                in_tangent: -tangent,
                out_tangent: tangent,
            }
        })
        .collect();
    path
}

fn point_searched_from_the_start(subpath: &crate::trim::Subpath, distance: f64) -> Point {
    let mut run = 0.0;
    for segment in &subpath.segments {
        let length = arclen::length(segment);
        if distance <= run + length && length > 0.0 {
            return segment.eval(arclen::parameter_at(segment, distance - run, length));
        }
        run += length;
    }
    subpath.segments.last().expect("a segment").end()
}

#[test]
fn resampling_measures_each_segment_once() {
    for segments in [50, 200, 2000] {
        for points in [segments, segments * 3 / 4 + 1, 7] {
            let path = outline(segments);
            let before = arclen::WHOLE_LENGTHS.with(std::cell::Cell::get);
            let resampled = resample_path(&path, SQUARE, &[points]);
            let measured = arclen::WHOLE_LENGTHS.with(std::cell::Cell::get) - before;
            assert_eq!(resampled.subpaths[0].vertices.len(), points);
            assert_eq!(measured, segments as u64, "{segments} into {points}");
        }
    }
}

#[test]
fn resampling_finds_the_points_a_search_from_the_start_finds() {
    let mut repeated = outline(12);
    let vertex = repeated.subpaths[0].vertices[4];
    let corner = EvaluatedVertex {
        in_tangent: Vec2::ZERO,
        out_tangent: Vec2::ZERO,
        ..vertex
    };
    repeated.subpaths[0].vertices.splice(4..5, [corner; 3]);
    let mut open = repeated.clone();
    open.subpaths[0].closed = false;
    open.subpaths[0].vertices.extend([corner; 2]);
    for path in [outline(60), repeated, open] {
        let pixels = subpaths(&EvaluatedGeometry::Path(path.clone().into()).to_path(SQUARE));
        let total: f64 = pixels[0].segments.iter().map(arclen::length).sum();
        for count in [3, 13, 200] {
            let closed = path.subpaths[0].closed;
            let spans = if closed { count } else { count - 1 };
            #[allow(clippy::cast_precision_loss)]
            let spacing = total / spans as f64;
            let resampled = resample_path(&path, SQUARE, &[count]);
            for (step, vertex) in resampled.subpaths[0].vertices.iter().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let expected = point_searched_from_the_start(&pixels[0], spacing * step as f64);
                assert_eq!(
                    (vertex.point.x.to_bits(), vertex.point.y.to_bits()),
                    (
                        (expected.x / 100.0).to_bits(),
                        (expected.y / 100.0).to_bits()
                    ),
                    "vertex {step} of {count}, closed: {closed}"
                );
            }
        }
    }
}

#[test]
fn a_scene_stops_between_its_items() {
    let mut items = vec![rectangle(0.5, 0.5, 0.5, 0.5)];
    items.resize(1_000, stroke(0.01));
    let looks = std::cell::Cell::new(0);
    let built = crate::build_scene_until(&items, SQUARE, &|| {
        looks.set(looks.get() + 1);
        looks.get() == 10
    });
    assert_eq!(built, Err(crate::Stopped));
    assert_eq!(looks.get(), 10);
}
