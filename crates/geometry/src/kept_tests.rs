use super::{BUILT, Entry, Recipe};
use crate::scene::HASHED;
use crate::{
    CanvasSize, DashBudget, EvaluatedGeometry, EvaluatedItem, EvaluatedPath, EvaluatedSubpath,
    EvaluatedTransform, EvaluatedVertex, KeptOutlines, StrokeStyle, VectorOp, VectorScene,
    build_scene, raster::coverage_key, trim::TrimSpan,
};
use alpha2_model::{FillRule, LineCap, LineJoin, Paint, Rgba, TrimMode};
use kurbo::{Affine, Point, Vec2};
use std::sync::Arc;

const SIZE: CanvasSize = CanvasSize::new(320, 180);

fn blob(x: f64, y: f64) -> EvaluatedItem {
    let vertices = (0..12_u8)
        .map(|step| {
            let (sin, cos) = libm::sincos(f64::from(step) * std::f64::consts::FRAC_PI_6);
            let radius = 0.1 + 0.03 * f64::from(step % 3);
            EvaluatedVertex {
                point: Point::new(x + radius * cos, y + radius * sin),
                in_tangent: Vec2::new(0.01 * sin, -0.01 * cos),
                out_tangent: Vec2::new(-0.01 * sin, 0.01 * cos),
            }
        })
        .collect();
    EvaluatedItem::Geometry(EvaluatedGeometry::Path(Arc::new(EvaluatedPath {
        subpaths: vec![EvaluatedSubpath {
            closed: true,
            vertices,
        }],
    })))
}

fn paint(red: f32) -> Paint {
    Paint::Solid {
        color: Rgba::new(red, 0.5, 0.25, 1.0),
    }
}

fn fill(opacity: f64) -> EvaluatedItem {
    EvaluatedItem::Fill {
        paint: paint(1.0),
        opacity,
        rule: FillRule::Nonzero,
    }
}

fn stroke(width: f64, dash: &[f64], dash_offset: f64) -> EvaluatedItem {
    EvaluatedItem::Stroke {
        paint: paint(0.0),
        width,
        opacity: 0.75,
        join: LineJoin::Round,
        miter_limit: 4.0,
        cap: LineCap::Butt,
        dash: dash.to_vec(),
        dash_offset,
    }
}

fn trim(end: f64) -> EvaluatedItem {
    EvaluatedItem::Trim {
        start: 0.1,
        end,
        offset: 0.0,
        mode: TrimMode::Together,
    }
}

fn group(items: &[EvaluatedItem], rotation_degrees: f64, opacity: f64) -> EvaluatedItem {
    EvaluatedItem::Group {
        items: items.into(),
        transform: EvaluatedTransform {
            rotation_degrees,
            opacity,
            ..EvaluatedTransform::default()
        },
    }
}

fn draw(kept: &mut KeptOutlines, items: &[EvaluatedItem]) -> VectorScene {
    kept.build_scene_until(items, &|| false)
        .expect("not stopped")
}

fn work_of<T>(run: impl FnOnce() -> T) -> (usize, usize) {
    let before = (BUILT.get(), HASHED.get());
    run();
    (BUILT.get() - before.0, HASHED.get() - before.1)
}

#[test]
fn a_frame_builds_and_hashes_only_the_paths_that_changed() {
    let work_of_a_second_frame = |still: u8| {
        let grouped: Vec<_> = (0..still)
            .map(|index| group(&[blob(0.05 * f64::from(index), 0.5), fill(1.0)], 0.0, 1.0))
            .collect();
        let flat: Vec<_> = (0..still)
            .map(|index| blob(0.05 * f64::from(index), 0.2))
            .collect();
        let at = |opacity: f64, x: f64| {
            let mut items = grouped.clone();
            items.extend(flat.iter().cloned());
            items.push(trim(0.8));
            items.push(stroke(0.02, &[0.03, 0.01], 0.0));
            items.push(fill(opacity));
            items.push(group(&[blob(x, 0.7), fill(1.0)], 0.0, 1.0));
            items
        };
        let mut kept = KeptOutlines::new(SIZE);
        let draw_and_find_coverage = |kept: &mut KeptOutlines, items: &[EvaluatedItem]| {
            for op in &draw(kept, items).ops {
                if let VectorOp::Fill {
                    path, rule, bounds, ..
                } = op
                {
                    std::hint::black_box(coverage_key(path, *rule, *bounds));
                }
            }
        };
        let first = work_of(|| draw_and_find_coverage(&mut kept, &at(0.25, 0.5)));
        assert_eq!(first, (2 * usize::from(still) + 1, usize::from(still) + 3));
        work_of(|| draw_and_find_coverage(&mut kept, &at(0.5, 0.6)))
    };
    assert_eq!(work_of_a_second_frame(3), (1, 1));
    assert_eq!(work_of_a_second_frame(12), (1, 1));
}

#[test]
fn a_scene_that_shares_outlines_equals_one_built_alone() {
    let still = [blob(0.3, 0.4), blob(0.6, 0.5)];
    let tree = |frame: u8| {
        let step = f64::from(frame % 4);
        vec![
            still[0].clone(),
            stroke(0.02, &[0.02, 0.01 + 0.005 * step], 0.0),
            stroke(0.01, &[0.03, 0.02], 0.1 * step),
            group(
                &[
                    still[1].clone(),
                    trim(0.5 + 0.1 * step),
                    stroke(0.015, &[], 0.0),
                ],
                0.0,
                0.5,
            ),
            group(&[still[0].clone(), fill(1.0)], 30.0 * step, 1.0),
            EvaluatedItem::Geometry(EvaluatedGeometry::Ellipse {
                center: Point::new(0.1 * step, 0.5),
                size: Vec2::new(0.2, 0.1),
                rotation_degrees: 0.0,
            }),
            trim(0.9),
            stroke(0.01 + 0.01 * step, &[0.01], 0.0),
            still[1].clone(),
            fill(0.2 * step),
        ]
    };
    for size in [SIZE, CanvasSize::new(97, 211)] {
        let mut kept = KeptOutlines::new(size);
        for frame in [0, 1, 2, 2, 3, 0, 4, 1] {
            let items = tree(frame);
            assert_eq!(
                draw(&mut kept, &items),
                build_scene(&items, size),
                "{frame}"
            );
        }
    }
}

#[test]
fn a_dashed_stroke_is_made_anew_when_the_strokes_before_it_leave_other_dashes() {
    let still = blob(0.5, 0.5);
    let tree = |first: &[f64]| {
        [
            still.clone(),
            stroke(0.01, first, 0.0),
            stroke(0.01, &[0.02, 0.02], 0.0),
            stroke(0.01, &[0.01, 0.01], 0.0),
        ]
    };
    let draw_with_few_dashes = |kept: &mut KeptOutlines, items: &[EvaluatedItem]| {
        let mut dashes = DashBudget::default();
        dashes.set_left(60.0);
        let scene = kept.build_within(items, &mut dashes, &|| false);
        (scene.expect("not stopped"), dashes.left())
    };
    let trees = [tree(&[]), tree(&[0.02, 0.03]), tree(&[])];
    let alone = trees
        .each_ref()
        .map(|items| draw_with_few_dashes(&mut KeptOutlines::new(SIZE), items));
    let dashed = |(scene, _): &(VectorScene, f64)| {
        scene
            .ops
            .iter()
            .map(|op| match op {
                VectorOp::Fill { opacity, .. } => (*opacity - 0.75).abs() < f32::EPSILON,
                _ => false,
            })
            .collect::<Vec<_>>()
    };
    assert_ne!(dashed(&alone[0]), dashed(&alone[1]));
    let mut kept = KeptOutlines::new(SIZE);
    for (items, alone) in trees.iter().zip(&alone) {
        assert_eq!(draw_with_few_dashes(&mut kept, items), *alone);
        assert_eq!(draw_with_few_dashes(&mut kept, items), *alone);
    }
}

#[test]
fn everything_an_outline_is_made_from_tells_it_apart() {
    let EvaluatedItem::Geometry(path) = blob(0.5, 0.5) else {
        unreachable!()
    };
    let ellipse = |x: f64| EvaluatedGeometry::Ellipse {
        center: Point::new(x, 0.5),
        size: Vec2::new(0.2, 0.1),
        rotation_degrees: 0.0,
    };
    let entry = Entry::of_geometry;
    let still = Affine::IDENTITY;
    let style = StrokeStyle {
        width: 2.0,
        join: LineJoin::Round,
        miter_limit: 4.0,
        cap: LineCap::Butt,
        dash: vec![3.0, 1.0],
        dash_offset: 0.0,
    };
    let stroked = |change: &dyn Fn(&mut StrokeStyle), dashes_left: f64| {
        let mut style = style.clone();
        change(&mut style);
        Recipe::of_paint(&[entry(&path)], still, Some((&style, dashes_left)))
    };
    let cut = |start: f64, end: f64, offset: f64, mode| {
        Recipe::of_cut(
            &[entry(&path)],
            still,
            TrimSpan { start, end, offset },
            mode,
        )
    };
    let filled = |entries: &[Entry], to_device| Recipe::of_paint(entries, to_device, None);
    let recipes = [
        filled(&[], still),
        filled(&[entry(&path)], still),
        filled(&[entry(&path)], Affine::scale(2.0)),
        filled(&[entry(&path).within(Affine::scale(2.0))], still),
        filled(&[entry(&path), entry(&path)], still),
        filled(&[entry(&ellipse(0.25))], still),
        filled(&[entry(&ellipse(0.5))], still),
        filled(&[entry(&ellipse(0.0))], still),
        filled(&[entry(&ellipse(-0.0))], still),
        filled(&[Entry::of_cut((Arc::default(), still))], still),
        filled(&[Entry::of_cut((Arc::default(), still))], still),
        stroked(&|_| (), 10.0),
        stroked(&|_| (), 9.0),
        stroked(&|style| style.width = 1.0, 10.0),
        stroked(&|style| style.join = LineJoin::Bevel, 10.0),
        stroked(&|style| style.miter_limit = 1.0, 10.0),
        stroked(&|style| style.cap = LineCap::Round, 10.0),
        stroked(&|style| style.dash[1] = 2.0, 10.0),
        stroked(&|style| style.dash_offset = 1.0, 10.0),
        stroked(&|style| style.dash.clear(), 10.0),
        cut(0.0, 0.5, 0.0, TrimMode::Together),
        cut(0.1, 0.5, 0.0, TrimMode::Together),
        cut(0.0, 0.6, 0.0, TrimMode::Together),
        cut(0.0, 0.5, 0.1, TrimMode::Together),
        cut(0.0, 0.5, 0.0, TrimMode::Individually),
    ];
    for (index, recipe) in recipes.iter().enumerate() {
        assert_eq!(
            recipes.iter().position(|other| other == recipe),
            Some(index)
        );
    }
    assert_eq!(filled(&[entry(&path)], still), recipes[1]);
    assert_eq!(
        stroked(&|style| style.dash.clear(), 9.0),
        stroked(&|style| style.dash.clear(), 10.0),
        "a solid stroke takes no dashes"
    );
}

#[test]
fn a_build_that_was_stopped_leaves_the_next_whole() {
    let items = [blob(0.3, 0.4), fill(1.0), blob(0.6, 0.5), fill(0.5)];
    let mut kept = KeptOutlines::new(SIZE);
    let asked = std::cell::Cell::new(0);
    let stopped = kept.build_scene_until(&items, &|| {
        asked.set(asked.get() + 1);
        asked.get() > 3
    });
    assert_eq!(stopped, Err(crate::Stopped));
    assert_eq!(draw(&mut kept, &items), build_scene(&items, SIZE));
}
