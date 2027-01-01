//! Stroke expansion into an outline filled with the nonzero rule.

use alpha2_model::{LineCap, LineJoin};
use kurbo::{Affine, BezPath, Cap, Join, Stroke, StrokeOpts};

/// Maximum deviation of kurbo's outline from the exact stroke, in device pixels.
const STROKE_TOLERANCE: f64 = 0.05;

const MAX_STROKE_DASHES: f64 = 100_000.0;
const MAX_PICTURE_DASHES: f64 = 200_000.0;
const SHORTEST_PATTERN_IN_PIXELS: f64 = 0.5;
const DOT_LENGTH_IN_PIXELS: f64 = 1.0 / 1_024.0;

/// The dashes one picture may still draw: 200,000 in all, at most 100,000 of them in one stroke.
#[derive(Clone, Debug)]
pub struct DashBudget {
    left: f64,
}

impl Default for DashBudget {
    fn default() -> Self {
        Self {
            left: MAX_PICTURE_DASHES,
        }
    }
}

impl DashBudget {
    pub(crate) const fn left(&self) -> f64 {
        self.left
    }

    pub(crate) const fn set_left(&mut self, left: f64) {
        self.left = left;
    }

    fn take(&mut self, dashes: f64) -> bool {
        let fits = dashes <= MAX_STROKE_DASHES.min(self.left);
        if fits {
            self.left -= dashes;
        }
        fits
    }
}

/// What a stroke covers.
#[derive(Clone, Debug, PartialEq)]
pub struct StrokeOutline {
    /// The covered area, filled with the nonzero rule.
    pub path: BezPath,
    /// The share of `path` the stroke covers: 1 unless its dashes are too fine or too many to
    /// draw, where `path` is the solid stroke and this is the share the dashes would cover.
    pub coverage: f64,
}

fn covered_share_of_line(pattern: &[f64], width: f64, cap: LineCap) -> f64 {
    let caps = match cap {
        LineCap::Butt => 0.0,
        LineCap::Round => width * std::f64::consts::FRAC_PI_4,
        LineCap::Square => width,
    };
    let covered: f64 = pattern
        .as_chunks()
        .0
        .iter()
        .map(|[dash, gap]| (dash + caps).min(dash + gap))
        .sum();
    covered / pattern.iter().sum::<f64>()
}

/// Gives each dash of no length `dot` of the gap after it, because kurbo draws no caps for a
/// segment whose ends are equal.
fn draw_dots(pattern: &mut [f64], dot: f64) {
    for [dash, gap] in pattern.as_chunks_mut().0 {
        if *dash == 0.0 {
            *dash = gap.min(dot);
            *gap -= *dash;
        }
    }
}

/// The length of a path's control polygon, an upper bound on its arc length.
fn control_length(path: &BezPath) -> f64 {
    let mut total = 0.0;
    let mut last = kurbo::Point::ZERO;
    let mut start = kurbo::Point::ZERO;
    for element in path.elements() {
        let points: &[kurbo::Point] = match element {
            kurbo::PathEl::MoveTo(p) => {
                last = *p;
                start = *p;
                continue;
            }
            kurbo::PathEl::LineTo(p) => std::slice::from_ref(p),
            kurbo::PathEl::QuadTo(a, b) => &[*a, *b],
            kurbo::PathEl::CurveTo(a, b, c) => &[*a, *b, *c],
            kurbo::PathEl::ClosePath => std::slice::from_ref(&start),
        };
        for point in points {
            total += crate::affine::distance(last, *point);
            last = *point;
        }
    }
    total
}

/// A stroke's style, in the pixels of the space it is drawn in.
#[derive(Clone, Debug, PartialEq)]
pub struct StrokeStyle {
    /// Full width.
    pub width: f64,
    /// How segments meet.
    pub join: LineJoin,
    /// Longest a miter reaches, as a multiple of half the width.
    pub miter_limit: f64,
    /// How open ends look.
    pub cap: LineCap,
    /// Alternating dash and gap lengths; solid when empty or all zero.
    pub dash: Vec<f64>,
    /// How far into the dash pattern the stroke starts.
    pub dash_offset: f64,
}

/// The outline `style` covers along `path`, transformed to device pixels by `to_device`. Dashes
/// come out of `budget`; a pattern shorter than half a device pixel is never dashed.
///
/// The pen is round in `path`'s space, so a non-uniform transform makes it elliptical, as in
/// After Effects. Empty for a width of zero or less.
#[must_use]
pub fn stroke_outline(
    path: &BezPath,
    style: &StrokeStyle,
    to_device: Affine,
    budget: &mut DashBudget,
) -> StrokeOutline {
    if style.width.is_nan() || style.width <= 0.0 || path.elements().is_empty() {
        return StrokeOutline {
            path: BezPath::new(),
            coverage: 1.0,
        };
    }
    let join = match style.join {
        LineJoin::Miter => Join::Miter,
        LineJoin::Round => Join::Round,
        LineJoin::Bevel => Join::Bevel,
    };
    let cap = match style.cap {
        LineCap::Butt => Cap::Butt,
        LineCap::Round => Cap::Round,
        LineCap::Square => Cap::Square,
    };
    let mut stroke = Stroke::new(style.width)
        .with_join(join)
        .with_miter_limit(style.miter_limit.max(1.0))
        .with_caps(cap);
    // Convert the device-pixel tolerance into the path's space.
    let scale = crate::affine::max_scale(to_device).max(1e-9);
    // An odd pattern repeats once more to pair dashes with gaps, as SVG reads it.
    let mut pattern = style.dash.clone();
    if pattern.len() % 2 == 1 {
        pattern.extend_from_slice(&style.dash);
    }
    let pattern_length: f64 = pattern.iter().sum();
    let mut coverage = 1.0;
    if pattern_length > 0.0 {
        #[expect(clippy::cast_precision_loss, reason = "a pattern has few entries")]
        let dashes = control_length(path) / pattern_length * (pattern.len() / 2) as f64;
        if style.dash.iter().sum::<f64>() * scale >= SHORTEST_PATTERN_IN_PIXELS
            && budget.take(dashes)
        {
            if style.cap != LineCap::Butt {
                draw_dots(&mut pattern, DOT_LENGTH_IN_PIXELS / scale);
            }
            stroke = stroke.with_dashes(style.dash_offset, pattern);
        } else {
            coverage = covered_share_of_line(&pattern, style.width, style.cap);
        }
    }
    let mut outline = kurbo::stroke(
        path.iter(),
        &stroke,
        &StrokeOpts::default(),
        STROKE_TOLERANCE / scale,
    );
    outline.apply_affine(to_device);
    StrokeOutline {
        path: outline,
        coverage,
    }
}
