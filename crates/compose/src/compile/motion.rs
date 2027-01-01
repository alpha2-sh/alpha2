use std::collections::BTreeSet;

use alpha2_model::{
    Animated, AnimatedPoint, Domain, Easing, EllipseGeometry, Extrapolation, GradientStop,
    Interpolation, Keyframe, MAX_KEYFRAMES, Paint, PathGeometry, PolystarGeometry,
    RectangleGeometry, Rgba, ShapeGeometry, Spread, Steps, Vec2, VisualProperties,
};
use alpha2_time::{MediaTime, TimeRange};

use crate::ComposeError;
use crate::lower::{AnimPrim, GeometryPrim, KeyPrim, KeyTime, PaintPrim, Preset, add_ticks};
use crate::spec::Fit;

use super::{Context, Rect, constant};

impl Context<'_> {
    pub(super) fn apply_motion(
        &self,
        visual: &mut VisualProperties,
        opacity: &Opacity,
        ramps: &[Ramp],
        clip: TimeRange,
    ) {
        if ramps.iter().any(Ramp::fades) {
            let (live, settled) = shown_ramps(ramps, Ramp::fades, clip);
            let still = factor(&settled, Ramp::opacity, clip.start().ticks());
            visual.opacity = moved(&opacity.keyframes(), &live, false, |time| {
                let factor = still * factor(&live, Ramp::opacity, time);
                #[allow(clippy::cast_possible_truncation)]
                let value = (f64::from(opacity.at(time)) * factor) as f32;
                let cut = live
                    .iter()
                    .any(|ramp| !(0.0..=1.0).contains(&ramp.mix(ramp.opacity, time)));
                Moved { value, cut }
            });
        }
        if ramps.iter().any(Ramp::moves)
            && let AnimatedPoint::Constant { value: base } = visual.position
        {
            let (live, _) = shown_ramps(ramps, Ramp::moves, clip);
            let adds = live.iter().all(|ramp| ramp.scale_pivot().is_none());
            visual.position = AnimatedPoint::from(moved(&[], &live, adds, |time| Moved {
                value: self.moved_point(base, ramps, clip, time),
                cut: live
                    .iter()
                    .any(|ramp| ramp.scale_pivot().is_some() && ramp.mix(ramp.scale, time) < 0.0),
            }));
        }
        if ramps.iter().any(Ramp::scales) {
            let (live, settled) = shown_ramps(ramps, Ramp::scales, clip);
            let still = factor(&settled, Ramp::scale, clip.start().ticks());
            let base = visual.scale.clone();
            let own = match &base {
                Animated::Keyframes { keyframes, .. } => keyframes.as_slice(),
                Animated::Constant { .. } | Animated::Data(_) | Animated::Split { .. } => &[],
            };
            visual.scale = moved(own, &live, false, |time| {
                #[allow(clippy::cast_possible_truncation)]
                let factor = (still * factor(&live, Ramp::scale, time)) as f32;
                let value = alpha2_eval::sample_vec2(
                    &base,
                    MediaTime::from_ticks(time),
                    &alpha2_eval::SampleContext::NONE,
                );
                Moved {
                    value: Vec2::new(value.x * factor, value.y * factor),
                    cut: live.iter().any(|ramp| ramp.mix(ramp.scale, time) < 0.0),
                }
            });
        }
    }

    fn moved_point(&self, base: Vec2, ramps: &[Ramp], clip: TimeRange, time: i64) -> Vec2 {
        let (width, height) = self.canvas_px();
        let shown = time.clamp(clip.start().ticks(), clip.end().ticks());
        let inner_first = ramps.iter().rev();
        let [x, y] = inner_first.fold([0.0, 0.0], |[mut x, mut y], ramp| {
            let live = ramp.start < clip.end().ticks() && ramp.end > clip.start().ticks();
            let time = if live { time } else { shown };
            if let Some(pivot) = ramp.scale_pivot() {
                #[expect(clippy::cast_possible_truncation, reason = "a scale factor")]
                let grown = (ramp.scale(time) - 1.0) as f32;
                x += grown * ((base.x - pivot.x) * width + x);
                y += grown * ((base.y - pivot.y) * height + y);
            }
            let [dx, dy] = ramp.offset(time);
            [x + dx, y + dy]
        });
        Vec2::new(base.x + x / width, base.y + y / height)
    }
}

fn shown_ramps(
    ramps: &[Ramp],
    affects: fn(&Ramp) -> bool,
    clip: TimeRange,
) -> (Vec<&Ramp>, Vec<&Ramp>) {
    ramps
        .iter()
        .filter(|ramp| affects(ramp))
        .partition(|ramp| ramp.start < clip.end().ticks() && ramp.end > clip.start().ticks())
}

fn factor(ramps: &[&Ramp], of: fn(&Ramp, i64) -> f64, time: i64) -> f64 {
    ramps.iter().map(|ramp| of(ramp, time)).product()
}

/// A picture fitted into an area.
///
/// A clip's source is a canvas-sized frame the engine contain-places its picture in. The
/// clip's anchor and masks are points of that frame, and its scale is that frame's.
pub(super) struct Fitted {
    /// The clip scale that gives it.
    pub(super) scale: Vec2,
    /// Its size in canvas pixels, unzoomed.
    pub(super) displayed: (f32, f32),
    /// The part of the frame the picture covers: its size and start, as fractions of the frame.
    pub(super) frame_part: Vec2,
    frame_offset: Vec2,
}

impl Fitted {
    /// A picture `size` pixels, contain-placed in a `canvas`-sized frame, fitted into `rect`
    /// as `fit` says.
    #[allow(clippy::cast_precision_loss)]
    pub(super) fn new(size: (u32, u32), canvas: (f32, f32), rect: Rect, fit: Fit) -> Self {
        let (width, height) = (size.0.max(1) as f32, size.1.max(1) as f32);
        let unit = (canvas.0 / width).min(canvas.1 / height);
        let frame_part = Vec2::new(width * unit / canvas.0, height * unit / canvas.1);
        let frame_offset = Vec2::new(0.5 * (1.0 - frame_part.x), 0.5 * (1.0 - frame_part.y));
        let fitted = |scale: Vec2, displayed: (f32, f32)| Self {
            scale,
            displayed,
            frame_part,
            frame_offset,
        };
        let uniform = |factor: f32| {
            fitted(
                Vec2::new(factor / unit, factor / unit),
                (width * factor, height * factor),
            )
        };
        match fit {
            Fit::Contain => uniform((rect.width / width).min(rect.height / height)),
            Fit::Cover => uniform((rect.width / width).max(rect.height / height)),
            Fit::None => uniform(1.0),
            Fit::Fill => fitted(
                Vec2::new(rect.width / width / unit, rect.height / height / unit),
                (rect.width, rect.height),
            ),
        }
    }

    /// The frame point at `point` of the picture.
    pub(super) fn in_frame(&self, point: Vec2) -> Vec2 {
        Vec2::new(
            self.frame_offset.x + point.x * self.frame_part.x,
            self.frame_offset.y + point.y * self.frame_part.y,
        )
    }
}

/// `keys` placed on `clip`: each key's timeline time, value and curve to the next. A key at the
/// node's end that would not follow the key before it falls one tick after it.
pub(super) fn resolve_keys<T: Clone>(
    keys: &[KeyPrim<T>],
    clip: TimeRange,
) -> Vec<(MediaTime, T, Easing)> {
    let length = clip.end().ticks() - clip.start().ticks();
    key_ticks(keys, length)
        .zip(keys)
        .map(|(ticks, key)| {
            (
                MediaTime::from_ticks(clip.start().ticks() + ticks),
                key.value.clone(),
                key.easing.clone(),
            )
        })
        .collect()
}

/// Each key's ticks from the start of a span `length` long, as [`resolve_keys`] places them.
fn key_ticks<T>(keys: &[KeyPrim<T>], length: i64) -> impl Iterator<Item = i64> + '_ {
    let mut previous: Option<i64> = None;
    keys.iter().map(move |key| {
        let mut ticks = match key.at {
            KeyTime::Ticks(ticks) => ticks,
            KeyTime::End => length,
        };
        if let Some(previous) = previous
            && ticks <= previous
        {
            ticks = previous + 1;
        }
        previous = Some(ticks);
        ticks
    })
}

/// The ticks of `anim`'s last key from the start of a span `length` long.
pub(crate) fn last_key<T>(anim: &AnimPrim<T>, length: i64) -> Option<i64> {
    match anim {
        AnimPrim::Value(_) => None,
        AnimPrim::Keys(keys, _) => key_ticks(keys, length).last(),
    }
}

/// Refuses animations whose last keys, `last` ticks after `clip`'s start, fall past the latest
/// time a project holds.
pub(super) fn keys_fit(
    last: impl IntoIterator<Item = Option<i64>>,
    clip: TimeRange,
    path: &str,
) -> Result<(), ComposeError> {
    for ticks in last.into_iter().flatten() {
        add_ticks(clip.start().ticks(), ticks, path)?;
    }
    Ok(())
}

/// `anim` as a property animation over `clip`.
pub(super) fn animated<T: Copy>(anim: &AnimPrim<T>, clip: TimeRange) -> Animated<T> {
    match anim {
        AnimPrim::Value(value) => constant(*value),
        AnimPrim::Keys(keys, sides) => Animated::Keyframes {
            keyframes: resolve_keys(keys, clip)
                .into_iter()
                .map(|(time, value, easing)| Keyframe {
                    time,
                    value,
                    interpolation: interpolation(&easing),
                })
                .collect(),
            before: sides.before,
            after: sides.after,
        },
    }
}

pub(super) fn effect_param(
    anim: &AnimPrim<alpha2_model::EffectValue>,
    clip: TimeRange,
) -> Animated<alpha2_model::EffectValue> {
    let mut param = animated(anim, clip);
    if let Animated::Keyframes { keyframes, .. } = &mut param {
        for keyframe in keyframes.iter_mut().filter(|key| !key.value.interpolates()) {
            keyframe.interpolation = Interpolation::Hold;
        }
    }
    param
}

fn cut_at_window(opacity: &Animated<f32>, start: i64, end: i64) -> Animated<f32> {
    let mut cut = opacity.clone();
    let mut key_at = |time: i64| {
        alpha2_eval::curves::insert_key(&mut cut, MediaTime::from_ticks(time), Domain::ANY)
    };
    let _ = key_at(start);
    if key_at(end).is_ok() && end - 1 > start {
        let _ = key_at(end - 1);
    }
    if let Animated::Keyframes { keyframes, .. } = &mut cut {
        for keyframe in keyframes {
            keyframe.value = keyframe.value.clamp(0.0, 1.0);
        }
    }
    cut
}

/// `opacity` shown over `start..end` of `0..len` and zero outside it.
pub(super) fn windowed(opacity: &Animated<f32>, start: i64, end: i64, len: i64) -> Animated<f32> {
    if start <= 0 && end >= len {
        return opacity.clone();
    }
    let opacity = &cut_at_window(opacity, start, end);
    let at = |time: i64| scalar_at(opacity, time).clamp(0.0, 1.0);
    let key = |time: i64, value: f32, interpolation: Interpolation| Keyframe {
        time: MediaTime::from_ticks(time),
        value,
        interpolation,
    };
    let mut keyframes = Vec::new();
    if start > 0 {
        keyframes.push(key(0, 0.0, Interpolation::Hold));
    }
    let mut moves_past_end = false;
    match opacity {
        Animated::Constant { value } => keyframes.push(key(start, *value, Interpolation::Hold)),
        Animated::Data(_) | Animated::Split { .. } => {
            keyframes.push(key(start, at(start), Interpolation::Hold));
        }
        Animated::Keyframes {
            keyframes: own,
            before,
            after,
        } => {
            let inside = own
                .iter()
                .filter(|keyframe| (start..=end).contains(&keyframe.time.ticks()))
                .cloned()
                .collect::<Vec<_>>();
            if inside
                .first()
                .is_none_or(|first| first.time.ticks() > start)
            {
                let interpolation = if moves_across(own, *before, *after, start) {
                    Interpolation::Linear
                } else {
                    Interpolation::Hold
                };
                keyframes.push(key(start, at(start), interpolation));
            }
            keyframes.extend(inside);
            moves_past_end =
                !after.is_hold() || own.last().is_some_and(|last| last.time.ticks() > end);
        }
    }
    if end < len {
        close_at(&mut keyframes, end, moves_past_end, at);
    }
    Animated::keyed(keyframes)
}

fn moves_across(
    own: &[Keyframe<f32>],
    before: Extrapolation,
    after: Extrapolation,
    time: i64,
) -> bool {
    let next = own.partition_point(|keyframe| keyframe.time.ticks() < time);
    match (next.checked_sub(1).map(|index| &own[index]), own.get(next)) {
        (Some(previous), Some(_)) => previous.interpolation != Interpolation::Hold,
        (Some(_), None) => !after.is_hold(),
        (None, Some(_)) => !before.is_hold(),
        (None, None) => false,
    }
}

fn close_at(
    keyframes: &mut Vec<Keyframe<f32>>,
    end: i64,
    moves_past_end: bool,
    at: impl Fn(i64) -> f32,
) {
    let hold = |time: i64, value: f32| Keyframe {
        time: MediaTime::from_ticks(time),
        value,
        interpolation: Interpolation::Hold,
    };
    let mut moves = moves_past_end;
    if let Some(last) = keyframes.last_mut()
        && last.time.ticks() == end
    {
        if last.value == 0.0 {
            last.interpolation = Interpolation::Hold;
            return;
        }
        keyframes.pop();
        moves = true;
    }
    let Some(last) = keyframes.last_mut() else {
        keyframes.push(hold(end, 0.0));
        return;
    };
    let cut = end - 1;
    if moves && last.interpolation != Interpolation::Hold {
        if last.time.ticks() >= cut {
            last.interpolation = Interpolation::Hold;
        } else {
            keyframes.push(hold(cut, at(cut)));
        }
    } else {
        last.interpolation = Interpolation::Hold;
    }
    keyframes.push(hold(end, 0.0));
}

/// Maps an area's unit square, and lengths in its shorter side, to canvas fractions.
#[derive(Clone, Copy)]
pub(super) struct Placement {
    rect: Rect,
    canvas: (f32, f32),
}

impl Placement {
    pub(super) const fn new(rect: Rect, canvas: (f32, f32)) -> Self {
        Self { rect, canvas }
    }

    fn point(self, [x, y]: [f32; 2]) -> Vec2 {
        Vec2::new(
            (self.rect.x + x * self.rect.width) / self.canvas.0,
            (self.rect.y + y * self.rect.height) / self.canvas.1,
        )
    }

    fn size(self, [x, y]: [f32; 2]) -> Vec2 {
        Vec2::new(
            x * self.rect.width / self.canvas.0,
            y * self.rect.height / self.canvas.1,
        )
    }

    pub(super) fn length(self, length: f32) -> f32 {
        length * self.rect.width.min(self.rect.height) / self.canvas.0.min(self.canvas.1)
    }

    fn path(self, path: &alpha2_model::Path) -> alpha2_model::Path {
        let mut placed = path.clone();
        for vertex in placed
            .subpaths
            .iter_mut()
            .flat_map(|subpath| &mut subpath.vertices)
        {
            vertex.point = self.point([vertex.point.x, vertex.point.y]);
            vertex.in_tangent = self.size([vertex.in_tangent.x, vertex.in_tangent.y]);
            vertex.out_tangent = self.size([vertex.out_tangent.x, vertex.out_tangent.y]);
        }
        placed
    }

    /// An outline placed on the canvas, animated over `clip`.
    pub(super) fn geometry(self, geometry: &GeometryPrim, clip: TimeRange) -> ShapeGeometry {
        let point = |anim: &AnimPrim<[f32; 2]>| {
            AnimatedPoint::from(animated(anim, clip).map(|value| self.point(*value)))
        };
        let size = |anim: &AnimPrim<[f32; 2]>| animated(anim, clip).map(|value| self.size(*value));
        let length = |anim: &AnimPrim<f32>| animated(anim, clip).map(|value| self.length(*value));
        match geometry {
            GeometryPrim::Rect {
                center,
                size: extent,
                corner,
                rotation,
            } => ShapeGeometry::Rectangle(RectangleGeometry {
                center: point(center),
                size: size(extent),
                corner_radius: length(corner),
                rotation_degrees: animated(rotation, clip),
            }),
            GeometryPrim::Ellipse {
                center,
                size: extent,
                rotation,
            } => ShapeGeometry::Ellipse(EllipseGeometry {
                center: point(center),
                size: size(extent),
                rotation_degrees: animated(rotation, clip),
            }),
            GeometryPrim::Circle {
                center,
                half_diagonals,
            } => ShapeGeometry::Ellipse(EllipseGeometry {
                center: point(center),
                size: animated(half_diagonals, clip).map(|radius| {
                    let across = radius * libm::hypotf(self.rect.width, self.rect.height);
                    Vec2::new(across / self.canvas.0, across / self.canvas.1)
                }),
                rotation_degrees: constant(0.0),
            }),
            #[allow(clippy::cast_precision_loss)]
            GeometryPrim::Polystar {
                kind,
                center,
                points,
                outer,
                inner,
                roundness,
                rotation,
            } => ShapeGeometry::Polystar(PolystarGeometry {
                kind: *kind,
                center: point(center),
                points: constant(*points as f32),
                outer_radius: length(outer),
                inner_radius: length(inner),
                outer_roundness: animated(roundness, clip),
                inner_roundness: constant(0.0),
                rotation_degrees: animated(rotation, clip),
            }),
            GeometryPrim::Path(path) => ShapeGeometry::Path(PathGeometry {
                data: None,
                path: constant(self.path(path)),
            }),
        }
    }

    pub(super) fn paint(self, paint: &PaintPrim) -> Paint {
        let stops = |stops: &[(f32, Rgba)]| {
            stops
                .iter()
                .map(|(offset, color)| GradientStop {
                    offset: *offset,
                    color: *color,
                })
                .collect::<Vec<_>>()
        };
        match paint {
            PaintPrim::Solid(color) => Paint::Solid { color: *color },
            PaintPrim::Linear {
                stops: colors,
                angle,
            } => {
                // The CSS gradient line: through the area's centre along `angle`, as long as the
                // area is across that direction.
                let (sin, cos) = libm::sincosf(angle.to_radians());
                let (width, height) = (self.rect.width, self.rect.height);
                let half = f32::midpoint(width * sin.abs(), height * cos.abs());
                let center = (self.rect.x + width / 2.0, self.rect.y + height / 2.0);
                let at = |sign: f32| {
                    Vec2::new(
                        (center.0 + sign * sin * half) / self.canvas.0,
                        (center.1 - sign * cos * half) / self.canvas.1,
                    )
                };
                Paint::LinearGradient {
                    start: at(-1.0),
                    end: at(1.0),
                    stops: stops(colors),
                    spread: Spread::default(),
                }
            }
            PaintPrim::Radial {
                stops: colors,
                center,
                radius,
            } => Paint::RadialGradient {
                center: self.point(*center),
                radius: self.length(*radius),
                stops: stops(colors),
                spread: Spread::default(),
            },
            PaintPrim::Conic {
                stops: colors,
                center,
                angle,
            } => Paint::ConicGradient {
                center: self.point(*center),
                angle_degrees: *angle,
                stops: stops(colors),
            },
        }
    }
}

pub(super) fn interpolation(easing: &Easing) -> Interpolation {
    Interpolation::from(easing.clone())
}

pub(super) const fn linear<T>(time: MediaTime, value: T) -> Keyframe<T> {
    Keyframe {
        time,
        value,
        interpolation: Interpolation::Linear,
    }
}

pub(super) fn step_ticks(steps: Steps, a: i64, b: i64) -> Vec<i64> {
    let (length, count) = (i128::from(b - a), i128::from(steps.count));
    let rises = (1..count).filter_map(|index| {
        let rise = (index * length + count - 1).div_euclid(count);
        i64::try_from(rise).ok().map(|rise| a + rise)
    });
    let ticks = [a, a + 1].into_iter().chain(rises).collect::<BTreeSet<_>>();
    ticks.into_iter().filter(|tick| *tick < b).collect()
}

pub(super) fn written_out(zoom: &Animated<f32>, span: TimeRange) -> Option<Animated<f32>> {
    let mut zoom = zoom.clone();
    alpha2_eval::curves::materialize(&mut zoom, span).ok()?;
    let Animated::Keyframes { keyframes, .. } = &zoom else {
        return Some(zoom);
    };
    let mut keys = Vec::with_capacity(keyframes.len());
    for (index, key) in keyframes.iter().enumerate() {
        match (&key.interpolation, keyframes.get(index + 1)) {
            (Interpolation::ValueBezier(_), Some(next)) => {
                let (from, to) = (key.time.ticks(), next.time.ticks());
                let pieces = SUBDIVISIONS.min(to - from);
                keys.extend((0..pieces).map(|piece| {
                    let tick = from + (to - from) * piece / pieces;
                    linear(MediaTime::from_ticks(tick), scalar_at(&zoom, tick))
                }));
            }
            _ => keys.push(key.clone()),
        }
    }
    Some(Animated::keyed(keys))
}

const RECIPROCAL_PIECES: i64 = 8;

const MAX_RECIPROCAL_PIECES: i64 = 256;

pub(super) fn reciprocal(zoom: &Animated<f32>, span: TimeRange) -> Option<Animated<f32>> {
    let mut zoom = zoom.clone();
    let continues =
        |side: Extrapolation| matches!(side, Extrapolation::Linear | Extrapolation::RepeatOffset);
    if let Animated::Keyframes { before, after, .. } = &zoom
        && (continues(*before) || continues(*after))
    {
        alpha2_eval::curves::materialize(&mut zoom, span).ok()?;
    }
    let Animated::Keyframes {
        keyframes,
        before,
        after,
    } = &zoom
    else {
        return Some(zoom);
    };
    let mut keys = Vec::new();
    for pair in keyframes.windows(2) {
        let (from, to) = (pair[0].time.ticks(), pair[1].time.ticks());
        let (ticks, interpolation) = match pair[0].interpolation {
            Interpolation::Hold => (vec![from], Interpolation::Hold),
            Interpolation::Steps(steps) => (step_ticks(steps, from, to), Interpolation::Hold),
            _ => {
                let pieces = reciprocal_pieces(pair[0].value, pair[1].value).min(to - from);
                let ticks = (0..pieces).map(|piece| from + (to - from) * piece / pieces);
                (ticks.collect(), Interpolation::Linear)
            }
        };
        if keys.len() + ticks.len() >= MAX_KEYFRAMES {
            return None;
        }
        keys.extend(ticks.into_iter().map(|tick| Keyframe {
            time: MediaTime::from_ticks(tick),
            value: scalar_at(&zoom, tick),
            interpolation: interpolation.clone(),
        }));
    }
    keys.extend(keyframes.last().map(|last| linear(last.time, last.value)));
    let kept = |side: Extrapolation| {
        if continues(side) {
            Extrapolation::Hold
        } else {
            side
        }
    };
    Some(Animated::Keyframes {
        keyframes: keys,
        before: kept(*before),
        after: kept(*after),
    })
}

fn reciprocal_pieces(from: f32, to: f32) -> i64 {
    let growth = f64::from((to - from).abs()) / f64::from(from.min(to));
    #[expect(clippy::cast_possible_truncation, reason = "at most 256")]
    let times_itself = growth.min(256.0).ceil() as i64;
    (times_itself * RECIPROCAL_PIECES).clamp(RECIPROCAL_PIECES, MAX_RECIPROCAL_PIECES)
}

fn scalar_at(animation: &Animated<f32>, tick: i64) -> f32 {
    alpha2_eval::sample_scalar(
        animation,
        MediaTime::from_ticks(tick),
        &alpha2_eval::SampleContext::NONE,
    )
}

const SUBDIVISIONS: i64 = 8;

fn curve_part(interpolation: &Interpolation, from: f64, to: f64) -> Option<Interpolation> {
    match interpolation {
        Interpolation::Linear => Some(Interpolation::Linear),
        Interpolation::CubicBezier(curve) => curve
            .between(from, to)
            .filter(|part| part.is_valid())
            .map(Interpolation::CubicBezier),
        Interpolation::Points { points } => {
            let at = |progress: f64| alpha2_model::easing_points_at(points, progress);
            let (low, high) = (at(from), at(to));
            let output = |y: f64| (y - low) / (high - low);
            let points = alpha2_model::easing_points_between(points, from, to, output)?;
            Some(if points.is_empty() {
                Interpolation::Linear
            } else {
                Interpolation::Points { points }
            })
        }
        Interpolation::Hold | Interpolation::Steps(_) | Interpolation::ValueBezier(_) => None,
    }
}

struct Move {
    start: i64,
    end: i64,
    interpolation: Interpolation,
}

impl Move {
    fn jumps(&self) -> Vec<i64> {
        match self.interpolation {
            Interpolation::Hold => vec![self.end],
            Interpolation::Steps(steps) => step_ticks(steps, self.start, self.end)
                .into_iter()
                .skip(1)
                .chain([self.end])
                .collect(),
            _ => Vec::new(),
        }
    }

    fn glides(&self) -> bool {
        !matches!(
            self.interpolation,
            Interpolation::Hold | Interpolation::Steps(_)
        )
    }

    fn part(&self, from: i64, to: i64) -> Option<Interpolation> {
        #[expect(clippy::cast_precision_loss, reason = "ticks of one motion")]
        let progress = |time: i64| (time - self.start) as f64 / (self.end - self.start) as f64;
        curve_part(&self.interpolation, progress(from), progress(to))
    }

    #[expect(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "ticks of one motion"
    )]
    fn corners(&self) -> Vec<i64> {
        let Interpolation::Points { points } = &self.interpolation else {
            return Vec::new();
        };
        let length = (self.end - self.start) as f64;
        points
            .iter()
            .map(|point| self.start + (f64::from(point.x) * length).round() as i64)
            .collect()
    }
}

struct Moved<T> {
    value: T,
    cut: bool,
}

fn moved<T: Clone + PartialEq>(
    base: &[Keyframe<T>],
    ramps: &[&Ramp],
    adds: bool,
    value: impl Fn(i64) -> Moved<T>,
) -> Animated<T> {
    let own = base
        .windows(2)
        .filter(|pair| pair[0].value != pair[1].value)
        .map(|pair| Move {
            start: pair[0].time.ticks(),
            end: pair[1].time.ticks(),
            interpolation: pair[0].interpolation.clone(),
        })
        .collect::<Vec<_>>();
    let ramps = ramps
        .iter()
        .map(|ramp| Move {
            start: ramp.start,
            end: ramp.end,
            interpolation: interpolation(&ramp.easing),
        })
        .collect::<Vec<_>>();
    let moves = || own.iter().chain(&ramps);
    let jumps = moves().flat_map(Move::jumps).collect::<BTreeSet<_>>();
    let mut times = base
        .iter()
        .map(|key| key.time.ticks())
        .collect::<BTreeSet<_>>();
    times.extend(ramps.iter().flat_map(|ramp| [ramp.start, ramp.end]));
    times.extend(jumps.iter().flat_map(|jump| [jump - 1, *jump]));
    let times = times.into_iter().collect::<Vec<_>>();
    let mut keyframes: Vec<Keyframe<T>> = Vec::new();
    let mut push = |time: i64, interpolation: Interpolation| {
        let key = Keyframe {
            time: MediaTime::from_ticks(time),
            value: value(time).value,
            interpolation,
        };
        let holds = |key: &Keyframe<T>| key.interpolation == Interpolation::Hold;
        let repeats = keyframes
            .last()
            .is_some_and(|last| holds(last) && holds(&key) && last.value == key.value);
        if !repeats {
            keyframes.push(key);
        }
    };
    for pair in times.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if b - a == 1 && jumps.contains(&b) {
            push(a, Interpolation::Hold);
            continue;
        }
        let next = own.partition_point(|segment| segment.end <= a);
        let active = own
            .get(next)
            .into_iter()
            .chain(&ramps)
            .filter(|segment| segment.start <= a && b <= segment.end && segment.glides())
            .collect::<Vec<_>>();
        let whole = match active.as_slice() {
            [] if jumps.contains(&(b + 1)) => Some(Interpolation::Hold),
            [] => Some(Interpolation::Linear),
            [only] if only.start == a && only.end == b => Some(only.interpolation.clone()),
            [only] => (!value(a).cut && !value(b).cut)
                .then(|| only.part(a, b))
                .flatten(),
            several => (adds
                && several
                    .iter()
                    .all(|segment| segment.interpolation == Interpolation::Linear))
            .then_some(Interpolation::Linear),
        };
        if let Some(interpolation) = whole {
            push(a, interpolation);
            continue;
        }
        let pieces = SUBDIVISIONS.min(b - a).max(1);
        let mut cuts = (0..pieces)
            .map(|piece| a + (b - a) * piece / pieces)
            .collect::<BTreeSet<_>>();
        cuts.extend(active.iter().flat_map(|segment| segment.corners()));
        for &time in cuts.range(a..b) {
            push(time, Interpolation::Linear);
        }
    }
    if let Some(&last) = times.last() {
        push(last, Interpolation::Linear);
    }
    if keyframes
        .windows(2)
        .all(|pair| pair[0].value == pair[1].value)
    {
        return constant(
            keyframes
                .pop()
                .map_or_else(|| value(0).value, |key| key.value),
        );
    }
    Animated::keyed(keyframes)
}

/// One entrance or exit at timeline times: opacity, travel (canvas pixels) and scale move from
/// their first value to their second over `start..end` along `easing`. The scale is about `pivot`,
/// a point of the canvas in fractions, or else about each picture's own anchor.
#[derive(Clone, Debug)]
pub(super) struct Ramp {
    pub(super) start: i64,
    pub(super) end: i64,
    pub(super) easing: Easing,
    pub(super) opacity: [f32; 2],
    pub(super) offset: [[f32; 2]; 2],
    pub(super) scale: [f32; 2],
    pub(super) pivot: Option<Vec2>,
}

impl Ramp {
    pub(super) fn enter(preset: &Preset, start: i64, end: i64, pivot: Option<Vec2>) -> Self {
        let [x, y] = preset.travel;
        Self {
            start,
            end,
            easing: preset.easing.clone(),
            opacity: [if preset.fade { 0.0 } else { 1.0 }, 1.0],
            offset: [[-x, -y], [0.0, 0.0]],
            scale: [preset.scale.unwrap_or(1.0), 1.0],
            pivot,
        }
    }

    pub(super) fn exit(preset: &Preset, start: i64, end: i64, pivot: Option<Vec2>) -> Self {
        Self {
            start,
            end,
            easing: preset.easing.clone(),
            opacity: [1.0, if preset.fade { 0.0 } else { 1.0 }],
            offset: [[0.0, 0.0], preset.travel],
            scale: [1.0, preset.scale.unwrap_or(1.0)],
            pivot,
        }
    }

    pub(super) fn fade(easing: &Easing, over: TimeRange, opacity: [f32; 2]) -> Self {
        Self {
            start: over.start().ticks(),
            end: over.end().ticks(),
            easing: easing.clone(),
            opacity,
            offset: [[0.0; 2]; 2],
            scale: [1.0; 2],
            pivot: None,
        }
    }

    pub(super) fn faded(&self, own: &Animated<f32>) -> Animated<f32> {
        let keyframes = match own {
            Animated::Keyframes { keyframes, .. } => keyframes.as_slice(),
            _ => &[],
        };
        moved(keyframes, &[self], false, |time| {
            let (own, mixed) = (scalar_at(own, time), self.mix(self.opacity, time));
            let bounded = own.clamp(0.0, 1.0);
            #[expect(clippy::cast_possible_truncation, reason = "an opacity")]
            let value = (f64::from(bounded) * self.opacity(time)) as f32;
            Moved {
                value,
                cut: own.total_cmp(&bounded).is_ne() || !(0.0..=1.0).contains(&mixed),
            }
        })
    }

    #[allow(clippy::float_cmp)]
    fn fades(&self) -> bool {
        self.opacity[0] != self.opacity[1]
    }

    #[allow(clippy::float_cmp)]
    fn travels(&self) -> bool {
        self.offset[0] != self.offset[1]
    }

    #[allow(clippy::float_cmp)]
    pub(super) fn scales(&self) -> bool {
        self.scale[0] != self.scale[1]
    }

    pub(super) fn moves_over(&self, node: TimeRange) -> Option<TimeRange> {
        #[expect(clippy::float_cmp, reason = "the values of a node that is not moved")]
        let is_still = |end: usize| {
            self.opacity[end] == 1.0 && self.offset[end] == [0.0; 2] && self.scale[end] == 1.0
        };
        let (from, to) = (node.start().ticks(), node.end().ticks());
        let (from, to) = match (is_still(0), is_still(1)) {
            (true, true) => return None,
            (false, true) => (from, to.min(self.end)),
            (true, false) => (from.max(self.start), to),
            (false, false) => (from, to),
        };
        (from < to).then(|| super::range(from, to))
    }

    fn scale_pivot(&self) -> Option<Vec2> {
        self.pivot.filter(|_| self.scales())
    }

    fn moves(&self) -> bool {
        self.travels() || self.scale_pivot().is_some()
    }

    #[allow(clippy::cast_precision_loss)]
    fn progress(&self, time: i64) -> f64 {
        if time <= self.start {
            return 0.0;
        }
        if time >= self.end {
            return 1.0;
        }
        let linear = (time - self.start) as f64 / (self.end - self.start) as f64;
        self.easing.apply(linear)
    }

    fn mix(&self, [from, to]: [f32; 2], time: i64) -> f64 {
        f64::from(from) + (f64::from(to) - f64::from(from)) * self.progress(time)
    }

    fn opacity(&self, time: i64) -> f64 {
        self.mix(self.opacity, time).clamp(0.0, 1.0)
    }

    fn scale(&self, time: i64) -> f64 {
        self.mix(self.scale, time).max(0.0)
    }

    #[allow(clippy::cast_possible_truncation)]
    fn offset(&self, time: i64) -> [f32; 2] {
        let [from, to] = self.offset;
        [
            self.mix([from[0], to[0]], time) as f32,
            self.mix([from[1], to[1]], time) as f32,
        ]
    }
}

/// A picture's opacity: its own, and its node's end fades.
pub(super) struct Opacity {
    pub(super) base: f32,
    pub(super) start: i64,
    pub(super) end: i64,
    pub(super) fade_in: i64,
    pub(super) fade_out: i64,
}

impl Opacity {
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    fn at(&self, time: i64) -> f32 {
        let ramp = |from: i64, length: i64| {
            if length <= 0 {
                1.0
            } else {
                ((time - from) as f64 / length as f64).clamp(0.0, 1.0)
            }
        };
        let fade_in = ramp(self.start, self.fade_in);
        let fade_out = if self.fade_out > 0 {
            1.0 - ramp(self.end - self.fade_out, self.fade_out)
        } else {
            1.0
        };
        (f64::from(self.base) * fade_in * fade_out) as f32
    }

    fn times(&self) -> BTreeSet<i64> {
        let ramps = [
            (self.start, self.fade_in),
            (self.end - self.fade_out, self.fade_out),
        ]
        .into_iter()
        .filter(|(_, length)| *length > 0)
        .map(|(from, length)| (from, from + length))
        .collect::<Vec<_>>();
        let mut times = ramps
            .iter()
            .flat_map(|&(from, to)| [from, to])
            .collect::<BTreeSet<_>>();
        let corners = times.iter().copied().collect::<Vec<_>>();
        for pair in corners.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let multiplied = ramps
                .iter()
                .filter(|&&(from, to)| from <= a && b <= to)
                .count();
            if multiplied > 1 {
                times.extend((1..SUBDIVISIONS).map(|piece| a + (b - a) * piece / SUBDIVISIONS));
            }
        }
        times
    }

    fn keyframes(&self) -> Vec<Keyframe<f32>> {
        self.times()
            .into_iter()
            .map(|time| linear(MediaTime::from_ticks(time), self.at(time)))
            .collect()
    }

    /// The opacity over `clip`: keyframes where it changes, else constant.
    pub(super) fn animation(&self, clip: TimeRange) -> Animated<f32> {
        let (start, end) = (clip.start().ticks(), clip.end().ticks());
        let mut times = self.times();
        times.extend([start, end]);
        let keyframes = times
            .into_iter()
            .filter(|time| (start..=end).contains(time))
            .map(|time| linear(MediaTime::from_ticks(time), self.at(time)))
            .collect::<Vec<_>>();
        // Exactly equal values everywhere are a constant.
        #[allow(clippy::float_cmp)]
        let unchanging = keyframes
            .windows(2)
            .all(|pair| pair[0].value == pair[1].value);
        if unchanging {
            constant(
                keyframes
                    .first()
                    .map_or(self.base, |keyframe| keyframe.value),
            )
        } else {
            Animated::keyed(keyframes)
        }
    }
}

#[cfg(test)]
#[path = "motion_tests.rs"]
mod tests;
