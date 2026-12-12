use alpha2_model::{CubicBezier, Easing};

use crate::ComposeError;
use crate::compile::Context;
use crate::spec::{Anim, Direction, EasingChoice, Key, Keys, Motion, MotionKind, Ramp};

use super::{AnimPrim, KeyPrim, KeyTime, Preset, Sides, add_ticks, seconds_to_ticks};

impl Context<'_> {
    /// Lowers `anim`, each of whose values `valid` accepts.
    pub(crate) fn anim<T: Clone>(
        path: &str,
        anim: &Anim<T>,
        valid: impl Fn(&T) -> bool,
    ) -> Result<AnimPrim<T>, ComposeError> {
        let invalid = |path: &str| Self::error(path, "a value is out of range");
        // `easing` names its field `easing`; here it is `ease`.
        let ease = |path: &str, choice: Option<&EasingChoice>| {
            Self::easing(path, choice)
                .map_err(|error| Self::error(&format!("{path}.ease"), error.message))
        };
        match anim {
            Anim::Value(value) if valid(value) => Ok(AnimPrim::Value(value.clone())),
            Anim::Value(_) => Err(invalid(path)),
            Anim::Ramp(ramp) => {
                if !valid(&ramp.from) || !valid(&ramp.to) {
                    return Err(invalid(path));
                }
                let at = Self::optional_time(path, "at", ramp.at)?.unwrap_or(0);
                let end = match Self::optional_time(path, "duration", ramp.duration)? {
                    Some(duration) => KeyTime::Ticks(add_ticks(at, duration, path)?),
                    None => KeyTime::End,
                };
                Ok(AnimPrim::Keys(
                    vec![
                        KeyPrim {
                            at: KeyTime::Ticks(at),
                            value: ramp.from.clone(),
                            easing: ease(path, ramp.ease.as_ref())?,
                        },
                        KeyPrim {
                            at: end,
                            value: ramp.to.clone(),
                            easing: Easing::Linear,
                        },
                    ],
                    Sides::default(),
                ))
            }
            Anim::Keys(keys) => {
                if keys.keys.is_empty() {
                    return Err(Self::error(path, "keys hold at least one key"));
                }
                let mut lowered = Vec::with_capacity(keys.keys.len());
                for (index, key) in keys.keys.iter().enumerate() {
                    let at = format!("{path}.keys[{index}]");
                    if !valid(&key.v) {
                        return Err(invalid(&format!("{at}.v")));
                    }
                    let ticks = Self::time(&at, "t", key.t)?;
                    if lowered
                        .last()
                        .is_some_and(|last: &KeyPrim<T>| last.at >= KeyTime::Ticks(ticks))
                    {
                        return Err(Self::error(
                            &format!("{at}.t"),
                            "keys are in increasing time",
                        ));
                    }
                    lowered.push(KeyPrim {
                        at: KeyTime::Ticks(ticks),
                        value: key.v.clone(),
                        easing: ease(&at, key.ease.as_ref())?,
                    });
                }
                Ok(AnimPrim::Keys(
                    lowered,
                    Sides {
                        before: keys.before.unwrap_or_default(),
                        after: keys.after.unwrap_or_default(),
                    },
                ))
            }
        }
    }

    /// A curve from `choice`: linear when absent.
    pub(crate) fn easing(
        path: &str,
        choice: Option<&EasingChoice>,
    ) -> Result<Easing, ComposeError> {
        Self::timed_easing(path, choice).map(|(easing, _)| easing)
    }

    pub(super) fn timed_easing(
        path: &str,
        choice: Option<&EasingChoice>,
    ) -> Result<(Easing, Option<f64>), ComposeError> {
        let refuse = |message: String| Self::error(&format!("{path}.easing"), message);
        match choice {
            None => Ok((Easing::Linear, None)),
            Some(EasingChoice::Named(name)) => {
                if let Some(easing) = alpha2_model::easing_presets::named(name) {
                    return Ok((easing, None));
                }
                match css_easing(name) {
                    Some(Ok(easing)) => Ok((easing, None)),
                    Some(Err(message)) => Err(refuse(message)),
                    None => Err(refuse(format!(
                        "unknown easing \"{name}\"; give a CSS easing name or function, or a family name such as ease-out-cubic"
                    ))),
                }
            }
            Some(EasingChoice::Spring(spring)) => {
                let made = alpha2_model::easing_presets::spring(
                    alpha2_model::easing_presets::Spring {
                        mass: spring.mass.unwrap_or(1.0),
                        stiffness: spring.stiffness,
                        damping: spring.damping,
                        velocity: spring.velocity.unwrap_or(0.0),
                    },
                    alpha2_model::easing_presets::PRESET_TOLERANCE,
                    alpha2_model::easing_presets::PRESET_POINTS,
                )
                .ok_or_else(|| {
                    refuse(format!(
                        "a spring has a mass, a stiffness and a damping above 0, and settles within {} seconds",
                        alpha2_model::easing_presets::MAX_SPRING_SECONDS
                    ))
                })?;
                Ok((made.easing, Some(made.settle_seconds)))
            }
            Some(EasingChoice::Curve(Easing::CubicBezier(curve))) if !curve.is_valid() => {
                Err(refuse(
                    "a cubic_bezier has finite points, and x1 and x2 that never run time backwards"
                        .to_owned(),
                ))
            }
            Some(EasingChoice::Curve(easing)) if !easing.is_valid() => Err(refuse(format!(
                "steps has 1 to {} steps, 2 or more for none, and points has at most {} that rise in x between 0 and 1",
                alpha2_model::MAX_EASING_STEPS,
                alpha2_model::MAX_EASING_POINTS
            ))),
            Some(EasingChoice::Curve(easing)) => Ok((easing.clone(), None)),
        }
    }

    pub(super) fn preset(
        &self,
        path: &str,
        field: &str,
        motion: &Motion,
    ) -> Result<Preset, ComposeError> {
        let path = format!("{path}.{field}");
        let refuse = |name: &str, what: &str| {
            Self::error(
                &format!("{path}.{name}"),
                format!("{name} is for {what} only"),
            )
        };
        let (easing, settles) = Self::timed_easing(&path, motion.easing.as_ref())?;
        let duration = match (motion.duration, settles) {
            (Some(seconds), _) => Self::time(&path, "duration", seconds)?,
            (None, Some(seconds)) => Self::time(&path, "easing", seconds)?,
            (None, None) => seconds_to_ticks(self.theme.fade_seconds),
        };
        if duration == 0 {
            return Err(Self::error(
                &format!("{path}.duration"),
                "a motion lasts longer than zero",
            ));
        }
        if motion.direction.is_some() && motion.kind != MotionKind::Slide {
            return Err(refuse("direction", "a slide"));
        }
        if motion.distance.is_some() && !matches!(motion.kind, MotionKind::Rise | MotionKind::Slide)
        {
            return Err(refuse("distance", "a rise or slide"));
        }
        if motion.size.is_some() && motion.kind != MotionKind::Scale {
            return Err(refuse("size", "a scale"));
        }
        if motion.fade.is_some() && motion.kind == MotionKind::Fade {
            return Err(refuse("fade", "a rise, slide or scale"));
        }
        let distance = match motion.distance {
            Some(distance) => Self::pixels(&path, "distance", distance)?,
            None => self.theme_px(self.theme.margin),
        };
        let direction = match motion.kind {
            MotionKind::Rise => Some(Direction::Up),
            MotionKind::Slide => Some(motion.direction.unwrap_or_default()),
            MotionKind::Fade | MotionKind::Scale => None,
        };
        let travel = match direction {
            None => [0.0, 0.0],
            Some(Direction::Up) => [0.0, -distance],
            Some(Direction::Down) => [0.0, distance],
            Some(Direction::Left) => [-distance, 0.0],
            Some(Direction::Right) => [distance, 0.0],
        };
        let scale = match (motion.kind, motion.size) {
            (MotionKind::Scale, Some(size)) if !(size.is_finite() && size >= 0.0) => {
                return Err(Self::error(
                    &format!("{path}.size"),
                    format!("{size} is not a size: it is finite and not negative"),
                ));
            }
            (MotionKind::Scale, size) => Some(size.unwrap_or(0.0)),
            _ => None,
        };
        Ok(Preset {
            duration,
            easing,
            fade: motion.kind == MotionKind::Fade || motion.fade.unwrap_or(true),
            travel,
            scale,
        })
    }
}

/// `anim` with each value mapped by `map`, if every value maps.
pub(super) fn map_anim<T, U>(anim: &Anim<T>, map: impl Fn(&T) -> Option<U>) -> Option<Anim<U>> {
    Some(match anim {
        Anim::Value(value) => Anim::Value(map(value)?),
        Anim::Ramp(ramp) => Anim::Ramp(Ramp {
            from: map(&ramp.from)?,
            to: map(&ramp.to)?,
            ease: ramp.ease.clone(),
            at: ramp.at,
            duration: ramp.duration,
        }),
        Anim::Keys(keys) => Anim::Keys(Keys {
            keys: keys
                .keys
                .iter()
                .map(|key| {
                    Some(Key {
                        t: key.t,
                        v: map(&key.v)?,
                        ease: key.ease.clone(),
                    })
                })
                .collect::<Option<Vec<_>>>()?,
            before: keys.before,
            after: keys.after,
        }),
    })
}

fn css_easing(text: &str) -> Option<Result<Easing, String>> {
    let (name, rest) = text.trim().split_once('(')?;
    let arguments: Vec<&str> = rest.strip_suffix(')')?.split(',').map(str::trim).collect();
    let number = |text: &str| text.parse::<f32>().ok().filter(|value| value.is_finite());
    Some(match name.trim() {
        "cubic-bezier" => match arguments.iter().map(|text| number(text)).collect::<Option<Vec<_>>>() {
            Some(values) if values.len() == 4 => {
                let curve = CubicBezier::new(values[0], values[1], values[2], values[3]);
                if curve.is_valid() {
                    Ok(Easing::CubicBezier(curve))
                } else {
                    Err("cubic-bezier() has x1 and x2 that never run time backwards".to_owned())
                }
            }
            _ => Err("cubic-bezier() takes four numbers".to_owned()),
        },
        "steps" => {
            let position = match arguments.get(1).copied() {
                None | Some("end" | "jump-end") => Some(alpha2_model::StepPosition::End),
                Some("start" | "jump-start") => Some(alpha2_model::StepPosition::Start),
                Some("jump-none") => Some(alpha2_model::StepPosition::None),
                Some("jump-both") => Some(alpha2_model::StepPosition::Both),
                Some(_) => None,
            };
            let steps = arguments
                .first()
                .and_then(|count| count.parse::<u32>().ok())
                .zip(position)
                .map(|(count, position)| alpha2_model::Steps { count, position })
                .filter(|steps| arguments.len() <= 2 && steps.is_valid());
            steps.map(Easing::Steps).ok_or_else(|| {
                format!(
                    "steps() takes 1 to {} steps (2 or more for jump-none) and a position: jump-start, jump-end, jump-none, jump-both, start or end",
                    alpha2_model::MAX_EASING_STEPS
                )
            })
        }
        "linear" => css_linear(&arguments).ok_or_else(|| {
            format!(
                "linear() starts at 0, ends at 1 and rises in input, through at most {} points between; use keys for any other shape",
                alpha2_model::MAX_EASING_POINTS
            )
        }),
        _ => return None,
    })
}

fn css_linear(stops: &[&str]) -> Option<Easing> {
    let mut points: Vec<(f64, Option<f64>)> = Vec::new();
    for stop in stops {
        let mut parts = stop.split_whitespace();
        let output = parts
            .next()?
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())?;
        let inputs = parts
            .map(|part| {
                part.strip_suffix('%')?
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite())
                    .map(|percent| percent / 100.0)
            })
            .collect::<Option<Vec<_>>>()?;
        match inputs.as_slice() {
            [] => points.push((output, None)),
            [input] => points.push((output, Some(*input))),
            [first, second] => {
                points.push((output, Some(*first)));
                points.push((output, Some(*second)));
            }
            _ => return None,
        }
    }
    // CSS Easing Functions Level 2: a stop without an input takes 0 when first, 1 when last,
    // and else a place evenly between its neighbours that have one.
    let last = points.len().checked_sub(1).filter(|last| *last >= 1)?;
    points[0].1.get_or_insert(0.0);
    points[last].1.get_or_insert(1.0);
    let mut index = 0;
    while index < last {
        let next = (index + 1..=last).find(|next| points[*next].1.is_some())?;
        let (from, to) = (points[index].1?, points[next].1?);
        #[expect(clippy::cast_precision_loss, reason = "a count of stops")]
        for (offset, point) in points[index + 1..next].iter_mut().enumerate() {
            let share = (offset + 1) as f64 / (next - index) as f64;
            point.1 = Some(from + (to - from) * share);
        }
        index = next;
    }
    let at = |index: usize| points[index].1.zip(Some(points[index].0));
    let ends = at(0)? == (0.0, 0.0) && at(last)? == (1.0, 1.0);
    #[expect(
        clippy::cast_possible_truncation,
        reason = "easing points are stored as `f32`"
    )]
    let table: Vec<alpha2_model::EasingPoint> = (1..last)
        .map(|index| {
            at(index).map(|(x, y)| alpha2_model::EasingPoint {
                x: x as f32,
                y: y as f32,
            })
        })
        .collect::<Option<_>>()?;
    let easing = Easing::Points { points: table };
    (ends && easing.is_valid()).then_some(easing)
}
