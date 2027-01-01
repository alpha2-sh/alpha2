use std::sync::LazyLock;

use crate::builtins::{
    CELLULAR_NOISE_ID, CHECKERBOARD_ID, FRACTAL_LAYERS, FRACTAL_NOISE_ID, GRID_ID,
    PLACED_CELLULAR_NOISE_ID, PLACED_CHECKERBOARD_ID, PLACED_FRACTAL_NOISE_ID, PLACED_GRID_ID,
    fractal_origin_name, noise_definitions, pattern_definitions,
};
use crate::gaussian_blur::{checked_params, checked_values};
use crate::{EffectDef, EffectId, EffectParams, GraphError, ParamValue, RenderError};

static DEFINITIONS: LazyLock<Vec<EffectDef>> =
    LazyLock::new(|| [noise_definitions(), pattern_definitions()].concat());

const FRACTAL_LAYER_SHIFT: [f64; 2] = [19.37, 7.71];

const PATTERN_REPEATS_AFTER_CELLS: f64 = 16_777_216.0;

pub(crate) fn placed_passes(id: &str) -> Option<&'static [&'static str]> {
    Some(match id {
        FRACTAL_NOISE_ID => &[PLACED_FRACTAL_NOISE_ID],
        CELLULAR_NOISE_ID => &[PLACED_CELLULAR_NOISE_ID],
        CHECKERBOARD_ID => &[PLACED_CHECKERBOARD_ID],
        GRID_ID => &[PLACED_GRID_ID],
        _ => return None,
    })
}

pub(crate) fn placed_pass(id: &str) -> Option<&'static str> {
    placed_passes(id).map(|passes| passes[0])
}

pub(crate) fn placed<'a>(
    effect: &EffectId,
    params: &EffectParams<'a>,
) -> Option<(EffectId, EffectParams<'a>)> {
    let pass = placed_pass(effect.as_str()).filter(|_| effect.version() == 1)?;
    let definition = DEFINITIONS
        .iter()
        .find(|definition| definition.id == effect.as_str())?;
    let params = match pass {
        PLACED_FRACTAL_NOISE_ID => fractal_noise(definition, params),
        PLACED_CELLULAR_NOISE_ID => cellular_noise(definition, params),
        PLACED_CHECKERBOARD_ID => squares(definition, params, 0.5),
        _ => squares(definition, params, 1.0),
    };
    Some((EffectId::from_static(pass, 1), params.ok()?))
}

struct Placement {
    cos_sin: [f64; 2],
    centre: [f64; 2],
}

impl Placement {
    fn of(definition: &EffectDef, params: &EffectParams) -> Result<Self, GraphError> {
        let [rotation] = checked_params(definition, params, ["rotation"])?;
        let [ParamValue::Vec2(offset)] = checked_values(definition, params, ["offset"])? else {
            return Err(RenderError::InvalidEffectParams.into());
        };
        let radians = -f64::from(rotation).to_radians();
        let (cos, sin) = (libm::cos(radians), libm::sin(radians));
        let [x, y] = offset.map(|moved| -f64::from(moved));
        Ok(Self {
            cos_sin: [cos, sin],
            centre: [cos * x - sin * y, sin * x + cos * y],
        })
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "the shader takes 32-bit parameters"
    )]
    fn cos_sin(&self) -> ParamValue {
        ParamValue::Vec2(self.cos_sin.map(|part| part as f32))
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the whole part fits 24 bits, and the rest is rounded once"
)]
fn whole_and_rest(position: f64) -> [f32; 2] {
    let mut whole = position.floor();
    let mut rest = (position - whole) as f32;
    if rest >= 1.0 {
        whole += 1.0;
        rest = 0.0;
    }
    let turns = (whole / PATTERN_REPEATS_AFTER_CELLS + 0.5).floor();
    [(whole - turns * PATTERN_REPEATS_AFTER_CELLS) as f32, rest]
}

fn cells(position: [f64; 2]) -> ParamValue {
    let [x, y] = position.map(whole_and_rest);
    ParamValue::Vec4([x[0], y[0], x[1], y[1]])
}

fn carried<'a, const N: usize>(
    definition: &EffectDef,
    params: &EffectParams<'a>,
    names: [&'static str; N],
    placement: &Placement,
) -> Result<EffectParams<'a>, GraphError> {
    let values = checked_values(definition, params, names)?;
    Ok(names.into_iter().zip(values).fold(
        EffectParams::new().with("cos_sin", placement.cos_sin()),
        |params, (name, value)| params.with(name, value),
    ))
}

fn fractal_noise<'a>(
    definition: &EffectDef,
    params: &EffectParams<'a>,
) -> Result<EffectParams<'a>, GraphError> {
    let placement = Placement::of(definition, params)?;
    let mut placed = carried(
        definition,
        params,
        [
            "kind",
            "scale",
            "stretch",
            "complexity",
            "sub_influence",
            "sub_scaling",
            "evolution",
            "contrast",
            "brightness",
            "seed",
        ],
        &placement,
    )?;
    let [scale, sub_scaling] = checked_params(definition, params, ["scale", "sub_scaling"])?;
    let [ParamValue::Vec2(stretch)] = checked_values(definition, params, ["stretch"])? else {
        return Err(RenderError::InvalidEffectParams.into());
    };
    let mut frequency = f64::from(scale);
    for octave in 0..FRACTAL_LAYERS {
        let origin = [0, 1].map(|axis| {
            placement.centre[axis] / f64::from(stretch[axis]) * frequency
                + FRACTAL_LAYER_SHIFT[axis] * f64::from(octave)
        });
        placed = placed.with(fractal_origin_name(octave), cells(origin));
        frequency /= f64::from(sub_scaling);
    }
    Ok(placed)
}

fn cellular_noise<'a>(
    definition: &EffectDef,
    params: &EffectParams<'a>,
) -> Result<EffectParams<'a>, GraphError> {
    let placement = Placement::of(definition, params)?;
    let [scale] = checked_params(definition, params, ["scale"])?;
    let origin = placement.centre.map(|part| part * f64::from(scale));
    Ok(carried(
        definition,
        params,
        ["kind", "scale", "jitter", "evolution", "seed", "invert"],
        &placement,
    )?
    .with("origin", cells(origin)))
}

fn squares<'a>(
    definition: &EffectDef,
    params: &EffectParams<'a>,
    periods_per_square: f64,
) -> Result<EffectParams<'a>, GraphError> {
    let placement = Placement::of(definition, params)?;
    let [size] = checked_params(definition, params, ["size"])?;
    let origin = placement.centre.map(|part| {
        let [_, rest] = whole_and_rest(part / f64::from(size) * periods_per_square);
        rest
    });
    let params = if definition.id == CHECKERBOARD_ID {
        carried(
            definition,
            params,
            ["size", "color_a", "color_b"],
            &placement,
        )?
    } else {
        carried(
            definition,
            params,
            ["size", "line_width", "color", "background"],
            &placement,
        )?
    };
    Ok(params.with("origin", ParamValue::Vec2(origin)))
}

#[cfg(test)]
mod tests {
    use super::whole_and_rest;

    #[test]
    fn a_position_is_split_into_a_whole_cell_and_a_rest_below_one() {
        assert_eq!(whole_and_rest(0.0), [0.0, 0.0]);
        assert_eq!(whole_and_rest(3.25), [3.0, 0.25]);
        assert_eq!(whole_and_rest(-3.25), [-4.0, 0.75]);
        assert_eq!(whole_and_rest(-1.0e-12), [0.0, 0.0]);
        assert_eq!(whole_and_rest(8_388_607.5), [8_388_607.0, 0.5]);
        assert_eq!(whole_and_rest(8_388_608.5), [-8_388_608.0, 0.5]);
        assert_eq!(whole_and_rest(-8_388_608.5), [8_388_607.0, 0.5]);
        assert_eq!(whole_and_rest(3.0 * 16_777_216.0 + 5.5), [5.0, 0.5]);
    }
}
