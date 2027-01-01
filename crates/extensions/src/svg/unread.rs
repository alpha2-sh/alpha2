//! What a document uses that usvg 0.47 and simplecss 0.2 pass over.

use std::collections::BTreeMap;
use std::str::FromStr as _;

use resvg::usvg::roxmltree::{Document, Node};
use svgtypes::{Color, FilterValueListParser, FuncIRI, IRI, Length, LengthListParser, Paint};

use super::css::{Statement, declarations, split, statements};
use super::document::Styles;
use super::modern::{geometry, is_page_share};
use super::names::{Element, attributes, values};
use crate::api::Diagnostic;

#[derive(Default)]
pub(super) struct Unread(BTreeMap<&'static str, (String, usize)>);

impl Unread {
    pub(super) fn scan(&mut self, doc: &Document<'_>, styles: &Styles<'_>) {
        for node in doc.descendants().filter(|node| node.has_tag_name("style")) {
            if matches!(node.attribute("type"), None | Some("text/css")) {
                self.sheet(node, node.text().unwrap_or_default());
            }
        }
        let root = doc.root_element();
        let mut next = Some(root);
        while let Some(node) = next {
            let inner = if let Some(element) = Element::of(node) {
                self.element(node, element, styles);
                node.first_element_child()
            } else {
                self.found(undrawn_element(node), node, 1);
                None
            };
            next = inner.or_else(|| {
                node.ancestors()
                    .take_while(|outer| *outer != root)
                    .find_map(|outer| outer.next_sibling_element())
            });
        }
    }

    pub(super) fn into_diagnostics(self) -> impl Iterator<Item = Diagnostic> {
        self.0
            .into_iter()
            .map(|(feature, (path, count))| Diagnostic::UnsupportedFeature {
                feature: feature.to_owned(),
                path,
                count,
            })
    }

    fn found(&mut self, feature: Option<&'static str>, node: Node<'_, '_>, places: usize) {
        if let Some(feature) = feature.filter(|_| places > 0) {
            self.0
                .entry(feature)
                .and_modify(|(_, count)| *count += places)
                .or_insert_with(|| (path_of(node), places));
        }
    }

    fn sheet(&mut self, node: Node<'_, '_>, text: &str) {
        for statement in statements(text) {
            match statement {
                Statement::At(rule) => self.found(at_rule(&text[rule]), node, 1),
                Statement::Rule { selectors, block } => {
                    let styles = declarations(text, block.clone())
                        .any(|one| !text[one.name].starts_with("--"));
                    let skipped = split(text, selectors, b',')
                        .filter(|one| styles && is_skipped(&text[one.clone()]))
                        .count();
                    self.found(Some("CSS selectors past CSS 2"), node, skipped);
                    self.found(Some(CUT_STYLES), node, cut_off(&text[block]));
                }
            }
        }
    }

    fn element(&mut self, node: Node<'_, '_>, element: Element, styles: &Styles<'_>) {
        if let Some(style) = node.attribute("style") {
            self.found(Some(CUT_STYLES), node, cut_off(style));
        }
        for declared in styles.declared(node) {
            self.found(unread_value(node, &declared), node, 1);
        }
        let elsewhere = element == Element::Use
            && values(node, "href").any(|href| !href.is_empty() && IRI::from_str(href).is_err());
        self.found(elsewhere.then_some("parts of another document"), node, 1);
    }
}

const CUT_STYLES: &str = "styles after one the CSS reader stops at";

pub(super) struct Declared<'a> {
    pub(super) name: &'a str,
    pub(super) value: &'a str,
    pub(super) important: bool,
    pub(super) styled: bool,
}

impl<'a> Declared<'a> {
    pub(super) fn of(
        node: Node<'a, '_>,
        styled: impl Iterator<Item = simplecss::Declaration<'a>>,
    ) -> Vec<Self> {
        let mut found: Vec<Self> = Vec::new();
        let mut add = |new: Self| {
            if !looks_at(new.name) {
                return;
            }
            match found.iter_mut().find(|known| known.name == new.name) {
                Some(known) if known.important && !new.important => {}
                Some(known) => *known = new,
                None => found.push(new),
            }
        };
        for (name, value) in attributes(node) {
            add(Self {
                name,
                value,
                important: false,
                styled: false,
            });
        }
        for declared in styled {
            add(Self {
                name: declared.name,
                value: declared.value,
                important: declared.important,
                styled: true,
            });
        }
        found
    }
}

pub(super) fn looks_at(name: &str) -> bool {
    Property::named(name).is_some()
}

#[derive(Clone, Copy)]
enum Property {
    Color,
    Filter,
    Geometry,
    Length,
    Lengths,
    Link(&'static str),
    Paint,
    RootBackground,
    RootBackgroundColor,
    Transform,
    Unread(&'static str),
    Word,
}

impl Property {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "fill" | "stroke" => Self::Paint,
            "color" | "flood-color" | "lighting-color" | "stop-color" => Self::Color,
            "background" | "background-image" => Self::RootBackground,
            "background-color" => Self::RootBackgroundColor,
            "filter" => Self::Filter,
            "clip-path" => Self::Link("CSS shapes in clip-path"),
            "mask" => Self::Link("CSS pictures in mask"),
            "transform" => Self::Transform,
            "cx" | "cy" | "d" | "height" | "r" | "rx" | "ry" | "width" | "x" | "y" => {
                Self::Geometry
            }
            "baseline-shift" | "fill-opacity" | "flood-opacity" | "font-size"
            | "letter-spacing" | "opacity" | "stop-opacity" | "stroke-dashoffset"
            | "stroke-miterlimit" | "stroke-opacity" | "stroke-width" | "word-spacing" => {
                Self::Length
            }
            "stroke-dasharray" => Self::Lengths,
            "clip-rule" | "display" | "fill-rule" | "font-family" | "font-style"
            | "font-weight" | "mix-blend-mode" | "stroke-linecap" | "stroke-linejoin"
            | "text-anchor" | "visibility" => Self::Word,
            "animation" | "animation-name" => Self::Unread("CSS animations"),
            "offset-path" | "rotate" | "scale" | "transform-box" | "translate" => {
                Self::Unread("CSS transform properties other than transform")
            }
            "text-transform" => Self::Unread("text-transform"),
            "vector-effect" => Self::Unread("vector-effect"),
            _ => return None,
        })
    }
}

fn unread_value(node: Node<'_, '_>, declared: &Declared<'_>) -> Option<&'static str> {
    let property = Property::named(declared.name)?;
    let value = declared.value.trim();
    let is_root = node.parent_element().is_none();
    if matches!(
        value,
        "" | "auto" | "inherit" | "initial" | "none" | "normal"
    ) {
        return None;
    }
    let unread = match property {
        Property::Paint => Paint::from_str(value).is_err().then(|| color(value)),
        Property::Color => is_unread_color(value).then(|| color(value)),
        Property::RootBackgroundColor => (is_root && is_unread_color(value)).then(|| color(value)),
        Property::RootBackground => {
            (is_root && value != "transparent").then_some("a background on the root")
        }
        Property::Filter => FilterValueListParser::from(value)
            .any(|function| function.is_err())
            .then_some("filter functions the reader does not know"),
        Property::Geometry => {
            let attribute = geometry(declared.name, value);
            let written = attribute.is_some() && attribute == node.attribute(declared.name);
            (declared.styled
                && is_sized_by(node.tag_name().name(), declared.name)
                && !is_page_share(node, value)
                && !written)
                .then_some("geometry in CSS")
        }
        Property::Length => {
            let unread = if is_number(value) {
                Length::from_str(value).is_err()
            } else {
                value.contains('(')
            };
            unread.then(|| length(value))
        }
        Property::Lengths => LengthListParser::from(value)
            .any(|length| length.is_err())
            .then(|| length(value)),
        Property::Link(feature) => FuncIRI::from_str(value).is_err().then_some(feature),
        Property::Transform => (declared.styled && svgtypes::Transform::from_str(value).is_err())
            .then_some("CSS units and functions in transform"),
        Property::Unread(feature) => {
            let applies = declared.styled || declared.name == "vector-effect";
            (applies && value != "view-box").then_some(feature)
        }
        Property::Word => value.contains('(').then_some("CSS functions"),
    };
    if unread.is_some() && value.contains("var(") {
        return Some("CSS variables");
    }
    unread
}

fn is_unread_color(value: &str) -> bool {
    value != "currentColor" && Color::from_str(value).is_err()
}

fn color(value: &str) -> &'static str {
    let function = value
        .split_once('(')
        .map_or("", |(name, _)| name.trim_start());
    match function {
        "rgb" | "rgba" | "hsl" | "hsla" => "rgb and hsl colors in the syntax of CSS Color 4",
        "hwb" => "hwb colors",
        "lab" | "lch" | "oklab" | "oklch" => "lab, lch, oklab and oklch colors",
        "color" | "color-mix" => "color() and color-mix() colors",
        "url" => "paints of another document",
        _ => "color names and notations past CSS Color 3",
    }
}

fn is_number(value: &str) -> bool {
    value.starts_with(|first: char| first.is_ascii_digit() || matches!(first, '+' | '-' | '.'))
}

fn length(value: &str) -> &'static str {
    if value.contains('(') {
        "calc() and functions like it"
    } else {
        "lengths in units past CSS 2"
    }
}

pub(super) fn is_sized_by(tag: &str, name: &str) -> bool {
    match tag {
        "circle" => matches!(name, "cx" | "cy" | "r"),
        "ellipse" => matches!(name, "cx" | "cy" | "rx" | "ry"),
        "image" | "svg" | "use" => matches!(name, "x" | "y" | "width" | "height"),
        "path" => name == "d",
        "rect" => matches!(name, "x" | "y" | "width" | "height" | "rx" | "ry"),
        _ => false,
    }
}

fn undrawn_element(node: Node<'_, '_>) -> Option<&'static str> {
    let in_svg = matches!(
        node.tag_name().namespace(),
        None | Some("http://www.w3.org/2000/svg")
    );
    if !in_svg {
        return None;
    }
    match node.tag_name().name() {
        "foreignObject" => {
            let replaced = node.parent_element().is_some_and(|outer| {
                outer.tag_name().name() == "switch"
                    && outer.children().any(|branch| Element::of(branch).is_some())
            });
            (!replaced).then_some("foreignObject elements")
        }
        "animate" | "animateColor" | "animateMotion" | "animateTransform" | "set" => {
            Some("animation elements")
        }
        "flowRoot" | "textArea" => Some("wrapped text elements"),
        "hatch" | "mesh" | "meshgradient" | "solidColor" | "solidcolor" => {
            Some("hatch, mesh and solid color paints")
        }
        _ => None,
    }
}

fn at_rule(rule: &str) -> Option<&'static str> {
    let rule = rule[1..].to_ascii_lowercase();
    let name_end = rule
        .find(|next: char| !next.is_ascii_alphanumeric() && next != '-')
        .unwrap_or(rule.len());
    let (name, condition) = rule.split_at(name_end);
    match name {
        "import" => Some("@import rules"),
        "media" => {
            let applies = condition.split(',').any(|query| {
                let query = query.trim();
                let other = query.strip_prefix("only").unwrap_or(query).trim_start();
                let dark = query.contains("prefers-color-scheme")
                    && query.contains("dark")
                    && !query.contains("not");
                !other.starts_with("print") && !dark
            });
            applies.then_some("@media rules")
        }
        "container" | "layer" | "scope" | "supports" => {
            Some("@container, @layer, @scope and @supports rules")
        }
        _ => None,
    }
}

fn is_skipped(selector: &str) -> bool {
    const AT_REST_NEVER: [&str; 9] = [
        "::",
        ":active",
        ":after",
        ":before",
        ":checked",
        ":disabled",
        ":focus",
        ":hover",
        ":target",
    ];
    simplecss::Selector::parse(selector).is_none()
        && (selector.contains(":not(")
            || !AT_REST_NEVER.iter().any(|never| selector.contains(never)))
}

/// simplecss ends a block at the first value it cannot read.
fn cut_off(block: &str) -> usize {
    let mut read = Some(simplecss::DeclarationTokenizer::from(block));
    declarations(block, 0..block.len())
        .filter(|one| {
            let (name, value) = (&block[one.name.clone()], &block[one.value.clone()]);
            let known = read
                .as_mut()
                .and_then(Iterator::next)
                .filter(|known| known.name == name.trim_start_matches('*'));
            let told = known.is_some_and(|known| {
                let whole = known.value == value || value.contains("/*");
                if !whole {
                    read = None;
                }
                whole || looks_at(name)
            });
            if known.is_none() {
                read = None;
            }
            !told && !name.starts_with('-') && !value.is_empty()
        })
        .count()
}

fn path_of(node: Node<'_, '_>) -> String {
    let mut steps: Vec<String> = node
        .ancestors()
        .filter(Node::is_element)
        .map(|node| {
            let name = node.tag_name().name();
            if node.parent_element().is_none() {
                return format!("/{name}");
            }
            let before = node
                .prev_siblings()
                .filter(|other| other.is_element() && other.tag_name().name() == name)
                .count();
            format!("/{name}[{before}]")
        })
        .collect();
    steps.reverse();
    steps.concat()
}
