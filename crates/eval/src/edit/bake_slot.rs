//! The values a bake target can name, found by property path.

use super::bake_context::BakeContext;
use alpha2_model::{
    Animated, AnimatedPoint, AudioEffect, AudioSend, Clip, ClipEffect, CompositionId, Domain,
    EffectParamType, EffectValue, NodeOp, PathGeometry, ShapeGeometry, ShapeMask, Vec2,
    VisualProperties,
};

pub(super) enum Slot<'a> {
    Scalar(&'a mut Animated<f32>, Domain),
    Vec2(&'a mut Animated<Vec2>, Domain),
    Point(&'a mut AnimatedPoint),
    Param(&'a mut Animated<EffectValue>, DeclaredParam),
    Path(&'a mut PathGeometry),
}

pub(super) type DeclaredParam = Option<(EffectParamType, Domain)>;

impl<'a> Slot<'a> {
    pub(super) fn into_channels(self) -> Result<(&'a mut [Animated<f32>], Option<Domain>), Self> {
        match self {
            Self::Vec2(Animated::Split { channels }, domain) => Ok((channels, Some(domain))),
            Self::Point(AnimatedPoint::Split { channels }) => Ok((channels, Some(Domain::ANY))),
            Self::Param(Animated::Split { channels }, declared) => {
                Ok((channels, declared.map(|(_, domain)| domain)))
            }
            other => Err(other),
        }
    }

    pub(super) fn json(self, channel: Option<usize>) -> Option<serde_json::Result<String>> {
        if let Some(channel) = channel {
            let (channels, _) = self.into_channels().ok()?;
            return channels.get(channel).map(serde_json::to_string);
        }
        Some(match self {
            Self::Scalar(value, _) => serde_json::to_string(value),
            Self::Vec2(value, _) => serde_json::to_string(value),
            Self::Point(value) => serde_json::to_string(value),
            Self::Param(value, _) => serde_json::to_string(value),
            Self::Path(geometry) => serde_json::to_string(&geometry.path),
        })
    }
}

fn indexed<'p>(property: &'p str, name: &str) -> Option<(usize, &'p str)> {
    let (index, rest) = property
        .strip_prefix(name)?
        .strip_prefix('[')?
        .split_once("].")?;
    Some((index.parse().ok()?, rest))
}

fn point_slot<'a>(value: &'a mut AnimatedPoint, within: &str) -> Option<Slot<'a>> {
    match (value, within) {
        (value, "") => Some(Slot::Point(value)),
        (AnimatedPoint::Path(motion), ".distance") => {
            Some(Slot::Scalar(&mut motion.distance, Domain::ANY))
        }
        _ => None,
    }
}

fn visual_slot<'a>(visual: &'a mut VisualProperties, field: &str) -> Option<Slot<'a>> {
    if let Some(within) = field.strip_prefix("position") {
        return point_slot(&mut visual.position, within);
    }
    Some(match field {
        "scale" => Slot::Vec2(&mut visual.scale, Domain::ANY),
        "rotation_degrees" => Slot::Scalar(&mut visual.rotation_degrees, Domain::ANY),
        "opacity" => Slot::Scalar(&mut visual.opacity, Domain::UNIT),
        _ => return None,
    })
}

pub(super) fn clip_slot<'a>(clip: &'a mut Clip, property: &str) -> Option<Slot<'a>> {
    if let Some(field) = property.strip_prefix("visual.") {
        return visual_slot(&mut clip.visual, field);
    }
    if let Some(field) = property.strip_prefix("audio.") {
        return BusValues {
            gain: &mut clip.audio.gain,
            pan: Some(&mut clip.audio.pan),
            sends: &mut [],
            effects: &mut clip.audio.effects,
        }
        .slot(field);
    }
    mask_slot(&mut clip.masks, property)
}

pub(super) struct BusValues<'a> {
    pub gain: &'a mut Animated<f32>,
    pub pan: Option<&'a mut Animated<f32>>,
    pub sends: &'a mut [AudioSend],
    pub effects: &'a mut [AudioEffect],
}

impl<'a> BusValues<'a> {
    pub(super) fn slot(self, field: &str) -> Option<Slot<'a>> {
        match field {
            "gain" => return Some(Slot::Scalar(self.gain, Domain::GAIN)),
            "pan" => return Some(Slot::Scalar(self.pan?, Domain::PAN)),
            _ => {}
        }
        if let Some((index, "gain")) = indexed(field, "sends") {
            let send = self.sends.get_mut(index)?;
            return Some(Slot::Scalar(&mut send.gain, Domain::GAIN));
        }
        let (index, path) = indexed(field, "effects")?;
        let mut found = None;
        self.effects
            .get_mut(index)?
            .for_each_param_mut(&mut |param| {
                if param.path() == path {
                    found = Some(Slot::Scalar(param.value, param.domain));
                }
            });
        found
    }
}

fn mask_slot<'a>(masks: &'a mut [ShapeMask], property: &str) -> Option<Slot<'a>> {
    let (index, field) = indexed(property, "masks")?;
    let mask = masks.get_mut(index)?;
    if field == "feather" {
        return Some(Slot::Scalar(&mut mask.feather, Domain::NON_NEGATIVE));
    }
    geometry_slot(&mut mask.shape, field.strip_prefix("shape.")?)
}

fn geometry_slot<'a>(shape: &'a mut ShapeGeometry, field: &str) -> Option<Slot<'a>> {
    if let Some(within) = field.strip_prefix("center") {
        return match shape {
            ShapeGeometry::Rectangle(geometry) => point_slot(&mut geometry.center, within),
            ShapeGeometry::Ellipse(geometry) => point_slot(&mut geometry.center, within),
            ShapeGeometry::Polystar(geometry) => point_slot(&mut geometry.center, within),
            ShapeGeometry::Path(_) => None,
        };
    }
    Some(match (shape, field) {
        (ShapeGeometry::Rectangle(geometry), "size") => {
            Slot::Vec2(&mut geometry.size, Domain::NON_NEGATIVE)
        }
        (ShapeGeometry::Rectangle(geometry), "corner_radius") => {
            Slot::Scalar(&mut geometry.corner_radius, Domain::NON_NEGATIVE)
        }
        (ShapeGeometry::Rectangle(geometry), "rotation_degrees") => {
            Slot::Scalar(&mut geometry.rotation_degrees, Domain::ANY)
        }
        (ShapeGeometry::Ellipse(geometry), "size") => {
            Slot::Vec2(&mut geometry.size, Domain::NON_NEGATIVE)
        }
        (ShapeGeometry::Ellipse(geometry), "rotation_degrees") => {
            Slot::Scalar(&mut geometry.rotation_degrees, Domain::ANY)
        }
        (ShapeGeometry::Polystar(geometry), "points") => {
            Slot::Scalar(&mut geometry.points, Domain::POLYSTAR_POINTS)
        }
        (ShapeGeometry::Polystar(geometry), "outer_radius") => {
            Slot::Scalar(&mut geometry.outer_radius, Domain::NON_NEGATIVE)
        }
        (ShapeGeometry::Polystar(geometry), "inner_radius") => {
            Slot::Scalar(&mut geometry.inner_radius, Domain::NON_NEGATIVE)
        }
        (ShapeGeometry::Polystar(geometry), "outer_roundness") => {
            Slot::Scalar(&mut geometry.outer_roundness, Domain::UNIT)
        }
        (ShapeGeometry::Polystar(geometry), "inner_roundness") => {
            Slot::Scalar(&mut geometry.inner_roundness, Domain::UNIT)
        }
        (ShapeGeometry::Polystar(geometry), "rotation_degrees") => {
            Slot::Scalar(&mut geometry.rotation_degrees, Domain::ANY)
        }
        (ShapeGeometry::Path(geometry), "path") => Slot::Path(geometry),
        _ => return None,
    })
}

fn declared(effect: &ClipEffect, name: &str) -> DeclaredParam {
    alpha2_model::builtin_effect(&effect.id)
        .and_then(|spec| spec.param(name))
        .map(|param| (param.param_type, param.domain()))
}

pub(super) fn effect_slot<'a>(effect: &'a mut ClipEffect, property: &str) -> Option<Slot<'a>> {
    let name = property.strip_prefix("effect.params.")?;
    let declared = declared(effect, name);
    Some(Slot::Param(effect.params.get_mut(name)?, declared))
}

fn declared_control(
    context: &BakeContext<'_>,
    composition: &CompositionId,
    name: &str,
) -> DeclaredParam {
    let group = context.composition(composition)?;
    let control = group.controls.iter().find(|control| control.name == name)?;
    match &context.node(composition, &control.node)?.op {
        NodeOp::Effect { effect, .. } | NodeOp::Transition { effect, .. } => {
            declared(effect, &control.param)
        }
        _ => None,
    }
}

pub(super) fn node_slot<'a>(
    context: &BakeContext<'_>,
    op: &'a mut NodeOp,
    property: &str,
) -> Option<Slot<'a>> {
    match op {
        NodeOp::Transition { progress, .. } if property == "progress" => {
            Some(Slot::Scalar(progress, Domain::UNIT))
        }
        NodeOp::Effect { effect, .. } | NodeOp::Transition { effect, .. } => {
            effect_slot(effect, property)
        }
        NodeOp::Transform { transform, .. } => {
            visual_slot(transform, property.strip_prefix("transform.")?)
        }
        NodeOp::KeyMix { opacity, .. } if property == "opacity" => {
            Some(Slot::Scalar(opacity, Domain::UNIT))
        }
        NodeOp::ShapeMask { masks, .. } => mask_slot(masks, property),
        NodeOp::Merge { layers } => {
            let (index, "opacity") = indexed(property, "layers")? else {
                return None;
            };
            Some(Slot::Scalar(
                &mut layers.get_mut(index)?.opacity,
                Domain::UNIT,
            ))
        }
        NodeOp::Group {
            composition,
            controls,
            ..
        } => {
            let name = property.strip_prefix("controls.")?;
            Some(Slot::Param(
                controls.get_mut(name)?,
                declared_control(context, composition, name),
            ))
        }
        _ => None,
    }
}
