use std::sync::LazyLock;

use crate::builtins::{OUTLINE_COMBINE_ID, OUTLINE_FILL_ID, outline_definition};
use crate::gaussian_blur::{checked_params, checked_values};
use crate::{
    EffectDef, EffectId, EffectParams, EffectRuntime, GraphError, ParamValue, RenderGraph,
    RenderNodeId,
};

static OUTLINE: LazyLock<EffectDef> = LazyLock::new(outline_definition);

const WIDEST_DRAWN_BY_TWO_RINGS: f64 = 3.0;
const FILL_ENDS_SHORT_OF_THE_WIDTH_BY: f64 = 1.5;
const MOST_GROWTH_PER_PASS: f64 = 2.6;

type Step = [f32; 2];

const NEAR_STEPS: [Step; 6] = [
    [1.0, 0.0],
    [1.0, 1.0],
    [2.0, 0.0],
    [2.0, 1.0],
    [1.0, 2.0],
    [2.0, 2.0],
];
const NEAR_REACH: f64 = 2.0 * std::f64::consts::SQRT_2;

pub(crate) const FILL_STEP_PARAMS: [&str; 3] = ["steps_0", "steps_1", "steps_2"];

fn fill_steps(width_pixels: f64) -> ([Step; 6], Vec<[Step; 4]>) {
    let reach = width_pixels - FILL_ENDS_SHORT_OF_THE_WIDTH_BY;
    let near = NEAR_STEPS.map(|step| {
        let length = libm::hypot(step[0].into(), step[1].into());
        if length <= reach { step } else { [0.0; 2] }
    });
    let growth = reach / NEAR_REACH;
    let (mut rings, mut most) = (0_u32, 1.0);
    while most < growth {
        rings += 1;
        most *= MOST_GROWTH_PER_PASS;
    }
    let each = libm::pow(growth, 1.0 / f64::from(rings.max(1)));
    let rings = (0..rings)
        .scan(NEAR_REACH, |filled, _| {
            let radius = *filled * (each - 1.0);
            *filled *= each;
            Some(ring(radius))
        })
        .collect();
    (near, rings)
}

fn with_steps<'a>(params: EffectParams<'a>, steps: &[Step]) -> EffectParams<'a> {
    let (pairs, _) = steps.as_chunks::<2>();
    FILL_STEP_PARAMS
        .into_iter()
        .zip(pairs)
        .fold(params, |params, (name, [a, b])| {
            params.with(name, ParamValue::Vec4([a[0], a[1], b[0], b[1]]))
        })
}

fn ring(radius: f64) -> [Step; 4] {
    #[expect(clippy::cast_possible_truncation, reason = "a few hundred texels")]
    let at = |sixteenths: f64| {
        let angle = sixteenths * std::f64::consts::TAU / 16.0;
        [libm::cos(angle), libm::sin(angle)].map(|part| (part * radius).round() as f32)
    };
    [at(0.0), at(1.0), at(2.0), at(3.0)]
}

impl RenderGraph<'_> {
    pub(crate) fn add_outline_in_passes(
        &mut self,
        source: RenderNodeId,
        params: &EffectParams,
        runtime: EffectRuntime,
    ) -> Result<Option<RenderNodeId>, GraphError> {
        let [width] = checked_params(&OUTLINE, params, ["width"])?;
        let [color] = checked_values(&OUTLINE, params, ["color"])?;
        let width_pixels = f64::from(width) * f64::from(self.size.height);
        if width_pixels <= WIDEST_DRAWN_BY_TWO_RINGS {
            return Ok(None);
        }
        let (near, rings) = fill_steps(width_pixels);
        let mut fill = self.add_internal_effect(
            OUTLINE_FILL_ID,
            source,
            with_steps(EffectParams::new(), &near),
            runtime,
            self.size,
        )?;
        let (last, earlier) = match rings.split_last() {
            Some((last, earlier)) => (*last, earlier),
            None => ([[0.0; 2]; 4], [].as_slice()),
        };
        for ring in earlier {
            let params = with_steps(EffectParams::new(), ring);
            fill = self.add_internal_effect(OUTLINE_FILL_ID, fill, params, runtime, self.size)?;
        }
        self.add_transition(
            EffectId::from_static(OUTLINE_COMBINE_ID, 1),
            source,
            fill,
            with_steps(
                EffectParams::new()
                    .with("width", ParamValue::Float(width))
                    .with("color", color),
                &last,
            ),
            EffectRuntime {
                progress: 0.5,
                ..runtime
            },
        )
        .map(Some)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{Step, fill_steps};

    #[expect(
        clippy::cast_possible_truncation,
        reason = "whole steps of a few texels"
    )]
    fn reached(width: f64) -> BTreeSet<(i32, i32)> {
        let mut reached = BTreeSet::from([(0, 0)]);
        let (near, rings) = fill_steps(width);
        let rings = rings.iter().map(<[Step; 4]>::as_slice);
        for steps in std::iter::once(near.as_slice()).chain(rings) {
            let sides = steps
                .iter()
                .map(|step| step.map(|part| part as i32))
                .flat_map(|[x, y]| [(x, y), (-y, x), (-x, -y), (y, -x)])
                .collect::<Vec<_>>();
            reached = reached
                .iter()
                .flat_map(|(x, y)| sides.iter().map(move |(dx, dy)| (x + dx, y + dy)))
                .chain(reached.iter().copied())
                .collect();
        }
        reached
    }

    #[test]
    fn the_fill_is_solid_to_near_the_width_and_never_passes_it() {
        for (width, short, rings) in [
            (3.1, 3.5, 0),
            (4.32, 3.5, 0),
            (8.64, 3.5, 1),
            (16.2, 3.5, 2),
            (32.4, 3.5, 3),
            (57.6, 3.5, 4),
            (64.8, 3.5, 4),
            (129.6, 6.0, 4),
        ] {
            assert_eq!(fill_steps(width).1.len(), rings, "{width}");
            let reached = reached(width);
            let solid = width - short;
            #[expect(clippy::cast_possible_truncation, reason = "a few hundred texels")]
            let side = width.ceil() as i32;
            for (x, y) in (-side..=side).flat_map(|y| (-side..=side).map(move |x| (x, y))) {
                let distance = libm::hypot(x.into(), y.into());
                assert!(
                    distance > solid || reached.contains(&(x, y)),
                    "a hole at {x}, {y} of a width of {width}"
                );
            }
            let farthest = reached
                .iter()
                .map(|(x, y)| libm::hypot((*x).into(), (*y).into()))
                .fold(0.0, f64::max);
            assert!(farthest <= width, "{farthest} of {width}");
        }
    }
}
