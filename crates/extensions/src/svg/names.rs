//! The elements, attributes and references of a document as usvg 0.47 reads them.

use std::str::FromStr as _;

use resvg::usvg::roxmltree::Node;
use svgtypes::{
    FilterValue, FilterValueListParser, FontShorthand, FuncIRI, IRI, Length, LengthListParser,
    LengthUnit, Paint,
};

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

/// The elements usvg converts; it drops every other element with its children, and takes an `a`
/// for a group, or for a `tspan` inside a text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Element {
    BasicShape,
    ClipPath,
    Filter,
    FilterImage,
    FilterPrimitive,
    Group,
    Image,
    Line,
    LinearGradient,
    Marker,
    Mask,
    Path,
    Pattern,
    Polyline,
    RadialGradient,
    Stop,
    Text,
    TextPath,
    TextReference,
    TextSpan,
    Use,
}

impl Element {
    pub(super) fn of(node: Node<'_, '_>) -> Option<Self> {
        if !node.is_element() || !matches!(node.tag_name().namespace(), None | Some(SVG_NS)) {
            return None;
        }
        Some(match node.tag_name().name() {
            "rect" | "circle" | "ellipse" => Self::BasicShape,
            "clipPath" => Self::ClipPath,
            "filter" => Self::Filter,
            "feImage" => Self::FilterImage,
            "feBlend"
            | "feColorMatrix"
            | "feComponentTransfer"
            | "feComposite"
            | "feConvolveMatrix"
            | "feDiffuseLighting"
            | "feDisplacementMap"
            | "feDistantLight"
            | "feDropShadow"
            | "feFlood"
            | "feFuncA"
            | "feFuncB"
            | "feFuncG"
            | "feFuncR"
            | "feGaussianBlur"
            | "feMerge"
            | "feMergeNode"
            | "feMorphology"
            | "feOffset"
            | "fePointLight"
            | "feSpecularLighting"
            | "feSpotLight"
            | "feTile"
            | "feTurbulence" => Self::FilterPrimitive,
            "a" if in_text(node) => Self::TextSpan,
            "a" | "defs" | "g" | "svg" | "switch" | "symbol" => Self::Group,
            "image" => Self::Image,
            "line" => Self::Line,
            "linearGradient" => Self::LinearGradient,
            "marker" => Self::Marker,
            "mask" => Self::Mask,
            "path" => Self::Path,
            "pattern" => Self::Pattern,
            "polyline" | "polygon" => Self::Polyline,
            "radialGradient" => Self::RadialGradient,
            "stop" => Self::Stop,
            "text" => Self::Text,
            "textPath" => Self::TextPath,
            "tref" => Self::TextReference,
            "tspan" => Self::TextSpan,
            "use" => Self::Use,
            _ => return None,
        })
    }

    pub(super) fn paints(self) -> bool {
        matches!(
            self,
            Self::BasicShape
                | Self::Line
                | Self::Path
                | Self::Polyline
                | Self::Text
                | Self::TextPath
                | Self::TextReference
                | Self::TextSpan
        )
    }

    pub(super) fn is_gradient(self) -> bool {
        matches!(self, Self::LinearGradient | Self::RadialGradient)
    }

    pub(super) fn is_paint_server(self) -> bool {
        self.is_gradient() || self == Self::Pattern
    }
}

pub(super) fn in_text(node: Node<'_, '_>) -> bool {
    let mut outside = node.ancestors().skip(1);
    outside
        .find(|node| node.tag_name().name() != "a")
        .is_some_and(|node| matches!(node.tag_name().name(), "text" | "textPath" | "tspan"))
}

/// A property whose value can name another element, or that usvg copies onto each element drawn
/// with it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Property {
    ClipPath,
    Dashes,
    Decoration,
    Fill,
    Filter,
    FontFamily,
    FontVariations,
    Marker,
    Mask,
    Stroke,
}

impl Property {
    /// The property of an attribute; usvg reads the shorthands only in styles.
    pub(super) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "clip-path" => Self::ClipPath,
            "fill" => Self::Fill,
            "filter" => Self::Filter,
            "font-family" => Self::FontFamily,
            "font-variation-settings" => Self::FontVariations,
            "marker-start" | "marker-mid" | "marker-end" => Self::Marker,
            "mask" => Self::Mask,
            "stroke" => Self::Stroke,
            "stroke-dasharray" => Self::Dashes,
            "text-decoration" => Self::Decoration,
            _ => return None,
        })
    }

    pub(super) fn paints(self) -> bool {
        matches!(self, Self::Fill | Self::Stroke)
    }

    /// The ids `value` names, in order; what usvg fails to parse names none.
    pub(super) fn targets(self, value: &str) -> Vec<&str> {
        match self {
            Self::Fill | Self::Stroke => match Paint::from_str(value) {
                Ok(Paint::FuncIRI(id, _)) => vec![id],
                _ => Vec::new(),
            },
            Self::Filter => FilterValueListParser::from(value)
                .map_while(Result::ok)
                .filter_map(|function| match function {
                    FilterValue::Url(id) => Some(id),
                    _ => None,
                })
                .collect(),
            Self::ClipPath | Self::Marker | Self::Mask => FuncIRI::from_str(value)
                .map(|link| link.0)
                .into_iter()
                .collect(),
            Self::Dashes | Self::Decoration | Self::FontFamily | Self::FontVariations => Vec::new(),
        }
    }
}

pub(super) fn declaration<'v>(name: &str, value: &'v str) -> Option<(Property, &'v str)> {
    match name {
        "font" => {
            let font = FontShorthand::from_str(value).ok()?;
            Some((Property::FontFamily, font.font_family))
        }
        "marker" => Some((Property::Marker, value)),
        _ => Some((Property::named(name)?, value)),
    }
}

/// Whether usvg may pass over the text of a `tspan` for this attribute or declaration on it.
pub(super) fn may_hide(name: &str, value: &str) -> bool {
    match name {
        "display" => matches!(value.trim(), "none" | "inherit"),
        "transform" | "requiredExtensions" | "requiredFeatures" | "systemLanguage" => true,
        _ => false,
    }
}

/// Whether a font size set by this attribute or declaration may come to nothing, for which usvg
/// passes over the text of the element and what inherits it.
pub(super) fn may_shrink_to_nothing(name: &str, value: &str) -> bool {
    let size = match name {
        "font-size" => value.trim(),
        "font" => FontShorthand::from_str(value).map_or("", |font| font.font_size),
        _ => return false,
    };
    match Length::from_str(size) {
        Ok(size) => match size.unit {
            LengthUnit::Em => size.number < 1.0,
            LengthUnit::Percent => size.number < 100.0,
            LengthUnit::Ex => true,
            _ => size.number < 0.01,
        },
        Err(_) => matches!(size, "xx-small" | "x-small" | "small" | "smaller"),
    }
}

pub(super) fn outer_paint(value: &str) -> Option<Property> {
    match Paint::from_str(value) {
        Ok(Paint::ContextFill) => Some(Property::Fill),
        Ok(Paint::ContextStroke) => Some(Property::Stroke),
        _ => None,
    }
}

pub(super) fn decorates(value: &str) -> bool {
    value
        .split(' ')
        .any(|line| matches!(line, "underline" | "overline" | "line-through"))
}

/// Lengths usvg keeps of a dash list: it doubles an odd one.
pub(super) fn dashes(value: &str) -> u64 {
    let entries = numbers(value);
    entries.saturating_mul(1 + entries % 2)
}

pub(super) fn numbers(value: &str) -> u64 {
    LengthListParser::from(value).flatten().count() as u64
}

pub(super) fn families(value: &str) -> u64 {
    entries(value)
}

pub(super) fn variations(value: &str) -> u64 {
    if value.eq_ignore_ascii_case("normal") {
        0
    } else {
        entries(value)
    }
}

fn entries(value: &str) -> u64 {
    1 + value.bytes().filter(|&byte| byte == b',').count() as u64
}

pub(super) fn filter_functions(value: &str) -> u64 {
    FilterValueListParser::from(value)
        .map_while(Result::ok)
        .filter(|function| !matches!(function, FilterValue::Url(_)))
        .count() as u64
}

/// The attributes usvg keeps, by local name.
pub(super) fn attributes<'a, 'input>(
    node: Node<'a, 'input>,
) -> impl Iterator<Item = (&'a str, &'a str)> + use<'a, 'input> {
    node.attributes()
        .filter(|attribute| {
            matches!(
                attribute.namespace(),
                None | Some(SVG_NS | XLINK_NS | XML_NS)
            )
        })
        .map(|attribute| (attribute.name(), attribute.value()))
}

/// Every value of the attributes usvg keeps as `name`. It mostly reads the first.
pub(super) fn values<'a, 'input, 'n>(
    node: Node<'a, 'input>,
    name: &'n str,
) -> impl Iterator<Item = &'a str> + use<'a, 'input, 'n> {
    attributes(node).filter_map(move |(known, value)| (known == name).then_some(value))
}

/// The ids `node` answers to: the one a `use` finds it by, and those other references may.
pub(super) fn ids<'a>(node: Node<'a, '_>) -> Vec<&'a str> {
    let mut found: Vec<&str> = node.attribute("id").into_iter().collect();
    for id in values(node, "id") {
        if !found.contains(&id) {
            found.push(id);
        }
    }
    found
}

pub(super) fn links<'a>(node: Node<'a, '_>) -> Vec<&'a str> {
    let mut found = Vec::new();
    for link in values(node, "href").filter_map(|href| IRI::from_str(href).ok()) {
        if !found.contains(&link.0) {
            found.push(link.0);
        }
    }
    found
}

/// The id a `use` or `tref` copies, which usvg looks up before it reads attributes.
pub(super) fn copied<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    let href = node
        .attribute((XLINK_NS, "href"))
        .or_else(|| node.attribute("href"))?;
    IRI::from_str(href).ok().map(|link| link.0)
}

/// The `use` elements inside `node`, which usvg looks for in the SVG namespace only.
pub(super) fn uses_inside<'a, 'input>(
    node: Node<'a, 'input>,
) -> impl Iterator<Item = Node<'a, 'input>> {
    node.descendants()
        .skip(1)
        .filter(|inner| inner.has_tag_name((SVG_NS, "use")))
}

#[cfg(test)]
mod tests {
    use resvg::usvg::roxmltree::Document;
    use resvg::usvg::{Options, Paint, Tree};

    use super::*;

    type Held = fn(&Tree) -> bool;

    fn svg(body: &str) -> String {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:s="http://www.w3.org/2000/svg" xmlns:z="urn:z" width="9" height="9">{body}</svg>"#
        )
    }

    fn converted(text: &str) -> Tree {
        Tree::from_str(text, &Options::default()).expect("converts")
    }

    fn marked<'a, 'input>(doc: &'a Document<'input>) -> Node<'a, 'input> {
        doc.descendants()
            .find(|node| node.attribute("at") == Some("here"))
            .expect("marked")
    }

    #[test]
    fn a_value_names_what_usvg_finds_with_it() {
        let spellings = [
            "url(#m)",
            "url( '#m' )",
            "url(' #m')",
            "url('#m ')",
            "url(\"#m\")",
            " url(#m) ",
            "url(#m) red",
            "url(#m) none",
            "url(#m) nothing",
            "url(#m)url(#m)",
            "blur(1) url(#m)",
            "url(#m) blur(1",
            "url('#m)",
            "url(m)",
            "URL(#m)",
            "none",
            "",
        ];
        let cases: [(&str, &str, Held); 4] = [
            (
                "mask",
                r##"<mask id="m"><rect width="9" height="9" fill="#fff"/></mask>"##,
                |tree| !tree.masks().is_empty(),
            ),
            (
                "clip-path",
                r#"<clipPath id="m"><rect width="9" height="9"/></clipPath>"#,
                |tree| !tree.clip_paths().is_empty(),
            ),
            (
                "filter",
                r#"<filter id="m"><feFlood/><feFlood/></filter>"#,
                |tree| {
                    tree.filters()
                        .iter()
                        .any(|filter| filter.primitives().len() == 2)
                },
            ),
            (
                "fill",
                r#"<linearGradient id="m"><stop/><stop offset="1"/></linearGradient>"#,
                |tree| !tree.linear_gradients().is_empty(),
            ),
        ];
        for (name, target, held) in cases {
            let property = Property::named(name).expect("known");
            for value in spellings {
                let escaped = value.replace('"', "&quot;");
                let tree = converted(&svg(&format!(
                    r#"{target}<rect width="5" height="5" {name}="{escaped}"/>"#
                )));
                let named = property.targets(value).contains(&"m");
                // usvg converts the filters before a value it cannot parse, then drops them all.
                if property != Property::Filter || !named {
                    assert_eq!(named, held(&tree), "{name}={value}");
                }
            }
        }
    }

    #[test]
    fn a_filter_list_names_every_link_before_its_first_error() {
        let targets = |value| Property::Filter.targets(value);
        assert_eq!(targets("url(#a) blur(1) url(#b)"), ["a", "b"]);
        assert_eq!(targets("url(#a) url(#a)"), ["a", "a"]);
        assert_eq!(targets("url(#a) blur(-1) url(#b)"), ["a"]);
    }

    #[test]
    fn an_href_names_what_usvg_finds_with_it() {
        for (href, named) in [
            (r##"href="#m""##, true),
            (r##"xlink:href="#m""##, true),
            (r##"xml:href="#m""##, true),
            (r##"s:href="#m""##, true),
            (r##"z:href="#m""##, false),
            (r#"href=" #m ""#, true),
            (r##"href="#m n""##, false),
            (r#"href="m""#, false),
            (r##"href="#m" xlink:href="#none""##, true),
        ] {
            let text = svg(&format!(
                r#"<linearGradient id="m"><stop/><stop offset="1"/></linearGradient><linearGradient at="here" id="g" {href}/><rect width="5" height="5" fill="url(#g)"/>"#
            ));
            let doc = Document::parse(&text).expect("parses");
            assert_eq!(links(marked(&doc)).contains(&"m"), named, "{href}");
            assert_eq!(
                !converted(&text).linear_gradients().is_empty(),
                named,
                "{href}"
            );
        }
    }

    #[test]
    fn a_use_copies_what_usvg_finds_with_its_href() {
        for (href, id, named) in [
            (r##"href="#m""##, r#"id="m""#, true),
            (r##"z:href="#m""##, r#"z:id="m""#, true),
            (r##"href="#none" xlink:href="#m""##, r#"id="m""#, true),
            (r##"href="#m" xlink:href="#none""##, r#"id="m""#, false),
            (r##"href="#m""##, r#"z:id="n" id="m""#, false),
        ] {
            let text = svg(&format!(
                r#"<defs><rect {id} width="5" height="5"/></defs><use at="here" {href}/>"#
            ));
            let doc = Document::parse(&text).expect("parses");
            let copies = copied(marked(&doc)).is_some_and(|link| {
                doc.descendants()
                    .any(|node| node.attribute("id") == Some(link))
            });
            assert_eq!(copies, named, "{href} {id}");
            assert_eq!(converted(&text).root().has_children(), named, "{href} {id}");
        }
    }

    #[test]
    fn an_element_answers_to_the_ids_usvg_finds_it_by() {
        for (id, named) in [
            (r#"id="m""#, true),
            (r#"xml:id="m""#, true),
            (r#"z:id="n" id="m""#, true),
            (r#"id="n""#, false),
        ] {
            let text = svg(&format!(
                r#"<linearGradient at="here" {id}><stop/><stop offset="1"/></linearGradient><rect width="5" height="5" fill="url(#m)"/>"#
            ));
            let doc = Document::parse(&text).expect("parses");
            assert_eq!(ids(marked(&doc)).contains(&"m"), named, "{id}");
            let tree = converted(&text);
            let painted = matches!(
                tree.root().children(),
                [resvg::usvg::Node::Path(path)]
                    if matches!(path.fill().map(resvg::usvg::Fill::paint), Some(Paint::LinearGradient(_)))
            );
            assert_eq!(painted, named, "{id}");
        }
        let text = svg(r#"<g at="here" z:id="use" id="first" xml:id="second" s:id="first"/>"#);
        let doc = Document::parse(&text).expect("parses");
        assert_eq!(ids(marked(&doc)), ["use", "first", "second"]);
    }

    #[test]
    fn usvg_drops_the_elements_without_a_name_in_the_table() {
        for (name, known) in [
            ("g", true),
            ("a", true),
            ("switch", true),
            ("s:g", true),
            ("z:g", false),
            ("foreignObject", false),
            ("G", false),
            ("style", false),
        ] {
            let text = svg(&format!(
                r#"<{name} at="here"><rect width="5" height="5"/></{name}>"#
            ));
            let doc = Document::parse(&text).expect("parses");
            assert_eq!(Element::of(marked(&doc)).is_some(), known, "{name}");
            assert_eq!(converted(&text).root().has_children(), known, "{name}");
        }
    }
}
