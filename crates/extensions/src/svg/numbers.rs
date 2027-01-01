//! Numbers usvg 0.47 cannot compute with: it unwraps the rectangles and sizes it multiplies.

use resvg::usvg::roxmltree::{Document, Node};

use super::names::{Element, attributes};
use crate::api::ExtensionError;

const MAX_MAGNITUDE: f64 = 1e15;
const MIN_SIDE: f64 = 1e-30;
const MIN_REGION_SIDE: f64 = 1e-6;

/// The largest side whose square fits the `u32` that usvg counts a kernel's cells in.
const MAX_KERNEL_SIDE: f64 = 65_535.0;

/// Past this `f32` holds no odd numbers, and a region of a few pixels can lose its sides.
const MAX_PLACE: f64 = 16_777_216.0;

const PLACES: [&str; 14] = [
    "cx",
    "cy",
    "d",
    "height",
    "points",
    "r",
    "transform",
    "width",
    "x",
    "x1",
    "x2",
    "y",
    "y1",
    "y2",
];

const GEOMETRY: [&str; 37] = [
    "cx",
    "cy",
    "d",
    "dx",
    "dy",
    "font-size",
    "fr",
    "fx",
    "fy",
    "gradientTransform",
    "height",
    "letter-spacing",
    "markerHeight",
    "markerWidth",
    "patternTransform",
    "points",
    "r",
    "radius",
    "refX",
    "refY",
    "rotate",
    "rx",
    "ry",
    "stdDeviation",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-width",
    "transform",
    "viewBox",
    "width",
    "word-spacing",
    "x",
    "x1",
    "x2",
    "y",
    "y1",
    "y2",
];

pub(super) fn check(doc: &Document<'_>) -> Result<(), ExtensionError> {
    let extreme = doc
        .descendants()
        .find_map(extreme_number)
        .or_else(|| region_lost_to_rounding(doc));
    match extreme {
        Some(why) => Err(ExtensionError::Budget(why)),
        None => Ok(()),
    }
}

fn region_lost_to_rounding(doc: &Document<'_>) -> Option<String> {
    let region = doc.descendants().find(|node| {
        let units = match Element::of(*node) {
            Some(Element::Filter) => "filterUnits",
            Some(Element::Mask) => "maskUnits",
            Some(Element::Pattern) => "patternUnits",
            _ => return false,
        };
        node.attribute(units) != Some("userSpaceOnUse")
    })?;
    let far = doc
        .descendants()
        .filter(|node| Element::of(*node).is_some())
        .find(|node| {
            attributes(*node).any(|(name, value)| {
                PLACES.binary_search(&name).is_ok()
                    && value.len() > 3
                    && numbers(value).any(|number| number > MAX_PLACE)
            })
        })?;
    Some(format!(
        "the SVG has a `{}` sized by what it is used on, and a `{}` more than {MAX_PLACE} from 0",
        region.tag_name().name(),
        far.tag_name().name()
    ))
}

fn extreme_number(node: Node<'_, '_>) -> Option<String> {
    let element = Element::of(node)?;
    let region = matches!(
        element,
        Element::Filter
            | Element::FilterImage
            | Element::FilterPrimitive
            | Element::Marker
            | Element::Mask
            | Element::Pattern
    );
    attributes(node).find_map(|(name, value)| {
        let tag = node.tag_name().name();
        if GEOMETRY.binary_search(&name).is_ok()
            && may_be_extreme(value)
            && numbers(value).any(|number| number > MAX_MAGNITUDE)
        {
            return Some(format!(
                "the SVG has a `{tag}` whose `{name}` holds a number past {MAX_MAGNITUDE:e}"
            ));
        }
        let least = match name {
            "width" | "height" | "markerWidth" | "markerHeight" if region => MIN_REGION_SIDE,
            "width" | "height" | "viewBox" => MIN_SIDE,
            _ => 0.0,
        };
        if numbers(value).any(|number| number > 0.0 && number < least) {
            return Some(format!(
                "the SVG has a `{tag}` whose `{name}` holds a number nearer to 0 than {least:e}"
            ));
        }
        if name == "order" && numbers(value).any(|number| number > MAX_KERNEL_SIDE) {
            return Some(format!(
                "the SVG has a `{tag}` of more than {MAX_KERNEL_SIDE} cells a side"
            ));
        }
        None
    })
}

fn may_be_extreme(value: &str) -> bool {
    let mut digits = 0;
    value.bytes().any(|byte| {
        digits = if byte.is_ascii_digit() { digits + 1 } else { 0 };
        digits > 15 || matches!(byte, b'e' | b'E')
    })
}

fn numbers(value: &str) -> impl Iterator<Item = f64> + '_ {
    let mut rest = value.as_bytes();
    std::iter::from_fn(move || {
        let start = rest
            .iter()
            .position(|byte| byte.is_ascii_digit() || *byte == b'.')?;
        let from = &rest[start..];
        let digits = |bytes: &[u8]| {
            bytes
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count()
        };
        let mut end = digits(from);
        if from.get(end) == Some(&b'.') {
            end += 1 + digits(&from[end + 1..]);
        }
        if matches!(from.get(end), Some(b'e' | b'E')) {
            let sign = usize::from(matches!(from.get(end + 1), Some(b'+' | b'-')));
            let exponent = digits(&from[(end + 1 + sign).min(from.len())..]);
            if exponent > 0 {
                end += 1 + sign + exponent;
            }
        }
        rest = &from[end..];
        let number = std::str::from_utf8(&from[..end]).ok()?;
        Some(number.parse().unwrap_or(0.0))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_read_as_path_data_writes_them() {
        let read = |value| numbers(value).collect::<Vec<_>>();
        assert_eq!(
            read("M1.5.5-2e3L4E+1,1e-2 3em 5ex.z"),
            [1.5, 0.5, 2e3, 40.0, 0.01, 3.0, 5.0, 0.0]
        );
        assert_eq!(read("none"), [0.0; 0]);
        assert_eq!(read("7e"), [7.0]);
        assert_eq!(read("1e400"), [f64::INFINITY]);
    }

    #[test]
    fn geometry_is_listed_in_order() {
        assert!(GEOMETRY.is_sorted() && PLACES.is_sorted());
    }

    #[test]
    fn only_numbers_that_can_be_extreme_are_parsed() {
        for (value, extreme) in [
            ("999999999999999", false),
            ("1000000000000000", true),
            ("12.5 999 0.123", false),
            ("1e3", true),
        ] {
            assert_eq!(may_be_extreme(value), extreme, "{value}");
        }
    }
}
