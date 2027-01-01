//! Estimates usvg's conversion cost on the parsed XML tree before usvg runs.
//!
//! usvg 0.47 expands `<use>` copies, matches every style rule against every element (descendant
//! combinators backtrack, so cost grows as a power of depth), resolves properties through
//! ancestors, splits arcs into cubics ([`super::path_data`]), copies marker content at every
//! vertex after its own node limit check, and converts the patterns, masks, clip paths, and
//! filters an element names by recursing into them. Its own limits do not bound this cost, so
//! documents over their share of [`super::MAX_READING`] or [`super::MAX_NESTING`], or whose
//! references form a ring, are refused.

use std::collections::{HashMap, HashSet};

use resvg::usvg::roxmltree::{Document, Node, NodeId};
use svgtypes::LengthListParser;

use super::names::{
    Element, Property, attributes, copied, dashes, declaration, decorates, families,
    filter_functions, ids, in_text, links, may_hide, may_shrink_to_nothing, numbers, outer_paint,
    uses_inside, values, variations,
};
use super::path_data::{PathData, path_data, points};
use super::strokes::{Strokes, WIDE, pixels};
use super::styles::{reading_steps, rule_bytes};
use super::unread::{Declared, looks_at};
use crate::api::ExtensionError;

/// Cost of one ancestry level per element for property inheritance (about 18 ns natively, three
/// selector steps).
const DEPTH_STEP: u64 = 3;

/// Most elements a selector match may visit; simplecss recurses per hop, so more could overflow
/// the stack.
const MAX_SELECTOR_HOPS: u32 = 512;

/// Most elements in the converted tree with `<use>` copies and markers in place. Matches usvg's
/// own limit, which markers bypass.
pub(super) const MAX_ELEMENTS: u64 = 1_000_000;

/// Nesting levels one paint, mask, clip path, filter, or template reference counts as. usvg
/// recurses through several frames per reference (about 5.7 kB of stack for a pattern), so
/// [`super::MAX_NESTING`] references of one level each would overflow a 1 MiB stack.
pub(crate) const REFERENCE_LEVELS: usize = 4;

/// Most vertices of a basic shape (a rounded rectangle's lines and corner cubics).
const SHAPE_VERTICES: u64 = 16;

/// Steps per character of a `<text>` element: shaping and one outline per glyph take about
/// 1.4 us a character natively.
const TEXT_CHAR_STEPS: u64 = 190;

/// Bytes per step of a `data:` URL, which usvg decodes again for every element that draws it, and
/// of a value it copies or compares.
const TEXT_BYTES_PER_STEP: u64 = 8;

const LISTED_BYTES_PER_STEP: u64 = 2;

/// Character pairs of one `<text>` element per step. usvg's horizontal layout walks a chunk from
/// its start for every cluster, about 0.5 ns per pair of characters natively.
const TEXT_PAIRS_PER_STEP: u64 = 15;

/// Steps for a character shaped again: usvg shapes a whole chunk of text for each span in it.
const TEXT_RESHAPED_STEPS: u64 = 47;

/// Bytes a path point can take in usvg's tree: the point and its verb, twice over because
/// tiny-skia's path builder grows its vectors by doubling and does not shrink them.
const POINT_BYTES: u64 = 2
    * (std::mem::size_of::<tiny_skia_path::Point>()
        + std::mem::size_of::<tiny_skia_path::PathVerb>()) as u64;

/// Bytes usvg holds for a character of a `<text>`, its outline included.
const TEXT_CHAR_BYTES: u64 = 640;

/// Bytes usvg holds for a run of a `<text>` with its own position or style: a chunk, its span, the
/// span laid out, and a path.
const TEXT_RUN_BYTES: u64 = 3072;

/// Times usvg keeps the paints and stroke of a run besides once for each path it draws: in the
/// span, and in the span laid out.
const TEXT_RUN_PAINTS: u64 = 2;

/// usvg keeps a decorated run's paint for the text and for each of its three possible lines.
const DECORATED_PAINTS: u64 = 4;

const LENGTH_STEPS: u64 = 8;

const LENGTHS_COPIED_PER_STEP: u64 = 8;

const LENGTH_BYTES: u64 = std::mem::size_of::<f32>() as u64;

/// usvg holds an entry and a separately allocated name for each font family.
const FAMILY_BYTES: u64 = 56;

const FAMILY_BYTES_PER_STEP: u64 = 2;

const VARIATION_STEPS: u64 = 16;

const VARIATION_BYTES: u64 = std::mem::size_of::<resvg::usvg::FontVariation>() as u64;

const FILTER_FUNCTION_STEPS: u64 = 160;

/// Bytes of the filter usvg makes of one filter function, its primitive and their names.
const FILTER_FUNCTION_BYTES: u64 = (std::mem::size_of::<resvg::usvg::filter::Filter>()
    + std::mem::size_of::<resvg::usvg::filter::Primitive>()
    + 128) as u64;

const STOP_BYTES: u64 = std::mem::size_of::<resvg::usvg::Stop>() as u64;

const STOP_MOVES_PER_STEP: u64 = 16;

#[derive(Clone, Copy)]
pub(super) struct Allowance {
    pub(super) steps: u64,
    pub(super) depth: usize,
    pub(super) held_bytes: u64,
}

impl Allowance {
    #[cfg(test)]
    const UNBOUNDED: Self = Self {
        steps: u64::MAX,
        depth: usize::MAX,
        held_bytes: u64::MAX,
    };
}

pub(super) struct Conversion {
    pub(super) steps: u64,
    pub(super) depth: usize,
    pub(super) held_bytes: u64,
}

#[derive(Default)]
pub(super) struct Styles<'a> {
    sheet: simplecss::StyleSheet<'a>,
    matched: HashMap<NodeId, Vec<usize>>,
}

impl<'a> Styles<'a> {
    pub(super) fn declared(&self, node: Node<'a, '_>) -> Vec<Declared<'a>> {
        let matched = self.matched.get(&node.id()).into_iter().flatten();
        let style = node.attribute("style").unwrap_or_default();
        Declared::of(
            node,
            matched
                .flat_map(|&rule| self.sheet.rules[rule].declarations.iter().copied())
                .chain(simplecss::DeclarationTokenizer::from(style)),
        )
    }
}

/// Pairs per step of a use of a gradient, pattern, clip path, mask or filter and one usvg made: it
/// looks each up among those it has collected.
const SERVER_PAIRS_PER_STEP: u64 = 32;

/// Pairs per step of a filter primitive's input and a primitive: usvg looks results up by name.
const INPUT_PAIRS_PER_STEP: u64 = 2;

/// Steps for an element usvg passes while it looks for a reference back to a pattern, clip path,
/// mask or filter.
const SCAN_STEPS: u64 = 2;

const NAME_STEPS: u64 = 16;

/// Bytes of an element in the document usvg reads into before it converts, in a vector that grows
/// by doubling, and those of each attribute or style declaration on it.
const READ_ELEMENT_BYTES: u64 = 96;
const READ_ATTRIBUTE_BYTES: u64 = 64;

/// Bytes of a style declaration's value besides its text: usvg copies each onto the element.
const READ_VALUE_BYTES: u64 = 32;

const DECLARATION_STEPS: u64 = 8;

/// Bytes usvg's tree takes for one element.
fn tree_bytes(element: Element) -> u64 {
    match element {
        Element::BasicShape
        | Element::Image
        | Element::Line
        | Element::Path
        | Element::Polyline
        | Element::Text => 512,
        Element::ClipPath
        | Element::Filter
        | Element::FilterImage
        | Element::FilterPrimitive
        | Element::Mask
        | Element::Pattern => 352,
        Element::Group | Element::Marker | Element::Use => 272,
        Element::LinearGradient | Element::RadialGradient => 160,
        Element::Stop | Element::TextPath | Element::TextReference | Element::TextSpan => 0,
    }
}

/// Counts the conversion cost of `doc`, refusing it past its allowance.
pub(super) fn conversion<'a>(
    doc: &'a Document<'_>,
    allowance: Allowance,
) -> Result<(Conversion, Styles<'a>), ExtensionError> {
    let mut count = Count::new(allowance);
    count.match_styles(doc)?;
    count.index(doc)?;
    let root = count.subtree(doc.root(), 0, 0)?;
    let compared = root
        .servers
        .iter()
        .zip(count.servers_shared)
        .map(|(servers, shared)| {
            servers
                .uses
                .saturating_mul(servers.made.saturating_add(shared))
        })
        .fold(0, u64::saturating_add);
    let steps = root
        .cost()
        .saturating_add(compared / SERVER_PAIRS_PER_STEP)
        .saturating_add(count.resolving)
        .saturating_add(count.matching);
    if steps > count.budget {
        return Err(too_costly(count.budget));
    }
    if root.elements > MAX_ELEMENTS {
        return Err(too_many());
    }
    if root.held_bytes > count.held_budget {
        return Err(too_much_held(count.held_budget));
    }
    let conversion = Conversion {
        steps,
        depth: root.height,
        held_bytes: root.held_bytes,
    };
    Ok((conversion, count.style_rules))
}

fn corner_curves(shape: Node<'_, '_>) -> (u64, u64) {
    let size = |names: &[&str]| {
        names
            .iter()
            .flat_map(|name| values(shape, name))
            .flat_map(|value| LengthListParser::from(value).flatten())
            .map(pixels)
            .fold(0.0, f64::max)
    };
    let radius = if shape.tag_name().name() == "rect" {
        size(&["rx", "ry"]).min(size(&["width", "height"]))
    } else {
        size(&["r", "rx", "ry"])
    };
    let curves = if radius > 0.0 { 4 } else { 0 };
    (curves, if radius > WIDE { curves } else { 0 })
}

fn too_many() -> ExtensionError {
    ExtensionError::Budget(format!(
        "the SVG converts to more than {MAX_ELEMENTS} elements with its `use` copies, markers, \
         and references in place"
    ))
}

fn too_costly(budget: u64) -> ExtensionError {
    ExtensionError::Budget(format!(
        "reading the SVG takes more than {budget} steps (its elements, each as deep as it nests, \
         its `use` copies, markers, and references, its paths' arcs, its widest strokes on curves, \
         and its styles read and matched against each element)"
    ))
}

fn too_much_held(budget: u64) -> ExtensionError {
    ExtensionError::Budget(format!(
        "the SVG converts to more than {budget} bytes of elements, path points, gradient stops, and \
         dash and font lists with its `use` copies, markers, and references, and the paths that \
         hold each paint and list"
    ))
}

fn too_much_read(budget: u64) -> ExtensionError {
    ExtensionError::Budget(format!(
        "the SVG's style rules, or its elements with the styles of each and its `use` copies, take \
         more than {budget} bytes to read"
    ))
}

fn ring() -> ExtensionError {
    ExtensionError::Malformed(
        "a paint, mask, clip path or filter of the SVG refers to itself".to_owned(),
    )
}

fn use_ring() -> ExtensionError {
    ExtensionError::Malformed("a `use` of the SVG copies itself through another element".to_owned())
}

/// One element's share of the converted tree, wherever it is copied.
#[derive(Clone, Copy, Default)]
struct Subtree {
    /// Sum of each element's depth below this one.
    depths: u64,
    elements: u64,
    /// Selector matching, declarations, `<use>` loop checks, path points, and gradient stops.
    work: u64,
    held_bytes: u64,
    read_bytes: u64,
    linked: u64,
    scanning: u64,
    servers: [Servers; Server::KINDS],
    /// Levels reached, itself included.
    height: usize,
}

#[derive(Clone, Copy, Default)]
struct Servers {
    uses: u64,
    made: u64,
}

#[derive(Clone, Copy)]
enum Server {
    ClipPath,
    Filter,
    LinearGradient,
    Mask,
    Pattern,
    RadialGradient,
}

impl Server {
    const KINDS: usize = Self::RadialGradient as usize + 1;

    fn of(element: Element) -> Option<Self> {
        Some(match element {
            Element::ClipPath => Self::ClipPath,
            Element::Filter => Self::Filter,
            Element::LinearGradient => Self::LinearGradient,
            Element::Mask => Self::Mask,
            Element::Pattern => Self::Pattern,
            Element::RadialGradient => Self::RadialGradient,
            _ => return None,
        })
    }
}

/// A subtree being counted, with the references, markers and `<use>` copies on the path when it
/// started, or counted.
#[derive(Clone, Copy)]
enum Counted {
    Counting(Enclosing),
    Done(Subtree),
}

#[derive(Clone, Copy, Default)]
struct Styling {
    steps: u64,
    bytes: u64,
}

impl Styling {
    fn declares(&mut self, declarations: &[simplecss::Declaration<'_>]) {
        let count = declarations.len() as u64;
        let text = declarations
            .iter()
            .map(|declared| declared.value.len() as u64)
            .sum::<u64>();
        self.steps = self
            .steps
            .saturating_add(count.saturating_mul(DECLARATION_STEPS))
            .saturating_add(text / TEXT_BYTES_PER_STEP);
        self.bytes = self
            .bytes
            .saturating_add(count.saturating_mul(READ_ATTRIBUTE_BYTES + READ_VALUE_BYTES))
            .saturating_add(text);
    }
}

#[derive(Clone, Copy, Default)]
struct Enclosing {
    references: usize,
    markers: usize,
    uses: usize,
}

#[derive(Clone, Copy, Default)]
struct Stops {
    count: u64,
    from_template: bool,
    removal_moves: u64,
}

#[derive(Clone, Copy)]
enum Reference {
    Copied(u64),
    Shared(u64),
    Template,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Paint {
    Server(NodeId),
    Outer(Property),
}

impl Paint {
    fn order(self) -> usize {
        match self {
            Self::Outer(Property::Fill) => 0,
            Self::Outer(_) => 1,
            Self::Server(target) => 2 + target.get_usize(),
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, Hash)]
struct Context {
    markers: Vec<NodeId>,
    fills: Vec<Paint>,
    strokes: Vec<Paint>,
    wrapping: Wrapping,
    lists: Lists,
    decorated: bool,
    positions: u64,
    outer: Outer,
}

#[derive(Clone, Default, PartialEq, Eq, Hash)]
struct Wrapping {
    targets: Vec<(Property, NodeId)>,
    functions: u64,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
struct Lists {
    dashes: u64,
    family_bytes: u64,
    variations: u64,
}

/// The paints and dashes of the element whose marker or `<use>` copy is drawn, which usvg copies
/// into its state there.
#[derive(Clone, Default, PartialEq, Eq, Hash)]
struct Outer {
    fills: Vec<NodeId>,
    strokes: Vec<NodeId>,
    dashes: u64,
}

struct Count<'a> {
    budget: u64,
    depth_limit: usize,
    held_budget: u64,
    styles: HashMap<NodeId, Styling>,
    style_rules: Styles<'a>,
    rules: Vec<Vec<(Property, &'a str)>>,
    styled: HashMap<NodeId, Vec<usize>>,
    declared: HashMap<NodeId, Vec<(Property, &'a str)>>,
    may_be_hidden: HashSet<NodeId>,
    text_may_vanish: bool,
    /// Counted subtrees per (element, context). usvg leaves out a marker inside itself, so a
    /// subtree reached again through a marker counts as empty; through a reference or a `<use>`
    /// copy it is a ring.
    subtrees: HashMap<(NodeId, usize), Counted>,
    /// The first element carrying each id, as usvg resolves `<use>`.
    ids: HashMap<&'a str, NodeId>,
    /// Every element carrying each id; a reference may resolve to any of them.
    all_ids: HashMap<&'a str, Vec<NodeId>>,
    inherits_wrapping: bool,
    names_outer_paint: bool,
    contexts: Vec<Context>,
    context_ids: HashMap<Context, usize>,
    /// The context each referenced element's ancestors give its content.
    outside: HashMap<NodeId, usize>,
    /// References, markers and `<use>` copies on the path being counted.
    entered: Enclosing,
    markers_entered: Vec<NodeId>,
    /// Paint servers and templates usvg converts once and shares.
    shared: HashSet<NodeId>,
    read: HashMap<NodeId, u64>,
    namers: HashMap<(Property, NodeId), Vec<NodeId>>,
    users: HashMap<NodeId, Vec<NodeId>>,
    servers_made: HashSet<NodeId>,
    servers_shared: [u64; Server::KINDS],
    /// Steps spent resolving the paints contexts name, one per candidate element.
    resolving: u64,
    /// Steps the metered pass over the style rules spent.
    matching: u64,
    /// Elements under and including each `<use>` target, which usvg checks per copy.
    descendants: HashMap<NodeId, u64>,
    used_inside: HashMap<NodeId, HashSet<NodeId>>,
    paths: HashMap<NodeId, PathData>,
    characters: HashMap<NodeId, u64>,
    nodes: u64,
    stops: HashMap<NodeId, Stops>,
    shareable: HashMap<NodeId, bool>,
    strokes: Strokes,
}

impl<'a> Count<'a> {
    fn new(allowance: Allowance) -> Self {
        Count {
            budget: allowance.steps,
            depth_limit: allowance.depth,
            held_budget: allowance.held_bytes,
            styles: HashMap::new(),
            style_rules: Styles::default(),
            rules: Vec::new(),
            styled: HashMap::new(),
            declared: HashMap::new(),
            may_be_hidden: HashSet::new(),
            text_may_vanish: false,
            subtrees: HashMap::new(),
            ids: HashMap::new(),
            all_ids: HashMap::new(),
            inherits_wrapping: false,
            names_outer_paint: false,
            contexts: vec![Context::default()],
            context_ids: HashMap::from([(Context::default(), 0)]),
            outside: HashMap::new(),
            entered: Enclosing::default(),
            markers_entered: Vec::new(),
            shared: HashSet::new(),
            read: HashMap::new(),
            namers: HashMap::new(),
            users: HashMap::new(),
            servers_made: HashSet::new(),
            servers_shared: [0; Server::KINDS],
            resolving: 0,
            matching: 0,
            descendants: HashMap::new(),
            used_inside: HashMap::new(),
            paths: HashMap::new(),
            characters: HashMap::new(),
            nodes: 0,
            stops: HashMap::new(),
            shareable: HashMap::new(),
            strokes: Strokes::default(),
        }
    }

    fn index(&mut self, doc: &'a Document<'_>) -> Result<(), ExtensionError> {
        let mut read = 0_u64;
        for node in doc.descendants() {
            self.nodes += 1;
            if let Some(id) = node.attribute("id") {
                // As in usvg, a `<use>` links to the first element carrying it.
                self.ids.entry(id).or_insert(node.id());
            }
            for id in ids(node) {
                self.all_ids.entry(id).or_default().push(node.id());
            }
            let mut declared = Vec::new();
            let mut hidden = false;
            for (name, value) in attributes(node) {
                declared.extend(Property::named(name).map(|property| (property, value)));
                hidden |= may_hide(name, value);
                self.text_may_vanish |= may_shrink_to_nothing(name, value);
                self.strokes.take(name, value);
            }
            if let Some(style) = node.attribute("style") {
                let steps = reading_steps(style);
                read = read.saturating_add(steps);
                if read > self.budget {
                    return Err(too_costly(self.budget));
                }
                let declarations: Vec<_> = simplecss::DeclarationTokenizer::from(style).collect();
                let styling = self.styles.entry(node.id()).or_default();
                styling.steps = styling.steps.saturating_add(steps);
                styling.declares(&declarations);
                for simplecss::Declaration { name, value, .. } in declarations {
                    declared.extend(declaration(name, value));
                    hidden |= may_hide(name, value);
                    self.text_may_vanish |= may_shrink_to_nothing(name, value);
                    self.strokes.take(name, value);
                }
            }
            if hidden {
                self.may_be_hidden.insert(node.id());
            }
            if !declared.is_empty() {
                self.declared.insert(node.id(), declared);
            }
        }
        self.matching = self.matching.saturating_add(read.saturating_mul(3));
        for &(property, value) in self.declared.values().chain(&self.rules).flatten() {
            self.inherits_wrapping |= wraps(property) && value == "inherit";
            self.names_outer_paint |= property.paints() && outer_paint(value).is_some();
        }
        for node in doc.descendants().filter(Node::is_element) {
            for name in self.names(node)? {
                self.namers.entry(name).or_default().push(node.id());
            }
            if let Some(link) = self
                .link(node)
                .filter(|_| Element::of(node) == Some(Element::Use))
            {
                self.users.entry(link.id()).or_default().push(node.id());
            }
        }
        Ok(())
    }

    fn sheet(
        &self,
        doc: &'a Document<'_>,
    ) -> Result<(simplecss::StyleSheet<'a>, u64, u64), ExtensionError> {
        let mut sheet = simplecss::StyleSheet::new();
        let (mut read, mut bytes) = (0_u64, 0_u64);
        for node in doc.descendants().filter(|node| node.has_tag_name("style")) {
            if !matches!(node.attribute("type"), None | Some("text/css")) {
                continue;
            }
            if let Some(text) = node.text() {
                read = read.saturating_add(reading_steps(text));
                bytes = bytes.saturating_add(rule_bytes(text));
                if read > self.budget / 2 {
                    return Err(too_costly(self.budget));
                }
                if bytes > self.held_budget {
                    return Err(too_much_read(self.held_budget));
                }
                sheet.parse_more(text);
            }
        }
        Ok((sheet, read, bytes))
    }

    /// Matches every style rule against every element as usvg will, stopping once the budget is
    /// spent.
    fn match_styles(&mut self, doc: &'a Document<'_>) -> Result<(), ExtensionError> {
        let (sheet, read, mut bytes) = self.sheet(doc)?;
        // usvg reads and matches the rules again, so this pass may spend half the budget and counts
        // too, as does the scan for what neither reads.
        self.matching = read.saturating_mul(3);
        if sheet.rules.is_empty() {
            return Ok(());
        }
        self.rules = sheet
            .rules
            .iter()
            .map(|rule| {
                rule.declarations
                    .iter()
                    .filter_map(|declared| declaration(declared.name, declared.value))
                    .collect()
            })
            .collect();
        for declared in sheet.rules.iter().flat_map(|rule| &rule.declarations) {
            self.strokes.take(declared.name, declared.value);
        }
        let declares = |rule: &simplecss::Rule<'_>, tells: fn(&str, &str) -> bool| {
            rule.declarations
                .iter()
                .any(|declared| tells(declared.name, declared.value))
        };
        let hiding: Vec<_> = sheet
            .rules
            .iter()
            .map(|rule| declares(rule, may_hide))
            .collect();
        let looked_at: Vec<_> = sheet
            .rules
            .iter()
            .map(|rule| declares(rule, |name, _| looks_at(name)))
            .collect();
        let mut matched = HashMap::<NodeId, Vec<usize>>::new();
        self.text_may_vanish = sheet
            .rules
            .iter()
            .any(|rule| declares(rule, may_shrink_to_nothing));
        let meter = Meter {
            left: std::cell::Cell::new(self.budget / 2 - read),
            deep: std::cell::Cell::new(false),
        };
        for node in doc.descendants().filter(Node::is_element) {
            let before = meter.left.get();
            let mut styling = Styling::default();
            for (at, rule) in sheet.rules.iter().enumerate() {
                if !meter.spend(1) {
                    return Err(too_costly(self.budget));
                }
                let element = Styled {
                    node,
                    hops: 0,
                    meter: &meter,
                };
                if rule.selector.matches(&element) {
                    if !meter.spend(u64::try_from(rule.declarations.len()).unwrap_or(u64::MAX)) {
                        return Err(too_costly(self.budget));
                    }
                    styling.declares(&rule.declarations);
                    if bytes.saturating_add(styling.bytes) > self.held_budget {
                        return Err(too_much_read(self.held_budget));
                    }
                    if looked_at[at] {
                        matched.entry(node.id()).or_default().push(at);
                    }
                    if hiding[at] {
                        self.may_be_hidden.insert(node.id());
                    }
                    if !self.rules[at].is_empty() {
                        self.styled.entry(node.id()).or_default().push(at);
                    }
                }
                if meter.deep.get() {
                    return Err(ExtensionError::Budget(format!(
                        "a style rule of the SVG looks more than {MAX_SELECTOR_HOPS} elements away from the one it styles"
                    )));
                }
                if meter.left.get() == 0 {
                    return Err(too_costly(self.budget));
                }
            }
            bytes = bytes.saturating_add(styling.bytes);
            styling.steps = styling.steps.saturating_add(before - meter.left.get());
            self.styles.insert(node.id(), styling);
        }
        self.style_rules = Styles { sheet, matched };
        // usvg's matching is added per converted copy in the subtree walk.
        self.matching = self
            .matching
            .saturating_add(self.budget / 2 - read - meter.left.get());
        Ok(())
    }

    /// The converted subtree of `node` at `level`, under context `inherited`.
    fn subtree(
        &mut self,
        node: Node<'a, '_>,
        level: usize,
        inherited: usize,
    ) -> Result<Subtree, ExtensionError> {
        if node.is_element() && level >= self.depth_limit {
            return Err(too_deep(self.depth_limit));
        }
        let key = (node.id(), inherited);
        match self.subtrees.get(&key) {
            Some(Counted::Counting(entered)) if self.entered.references > entered.references => {
                return Err(ring());
            }
            Some(Counted::Counting(entered)) if self.entered.markers > entered.markers => {
                return Ok(Subtree::default());
            }
            Some(Counted::Counting(entered)) if self.entered.uses > entered.uses => {
                return Err(use_ring());
            }
            Some(Counted::Counting(_)) => return Ok(Subtree::default()),
            Some(Counted::Done(known)) => {
                if level + known.height > self.depth_limit {
                    return Err(too_deep(self.depth_limit));
                }
                return Ok(*known);
            }
            None => {}
        }
        self.subtrees.insert(key, Counted::Counting(self.entered));
        let own = if node.is_element() {
            match Element::of(node) {
                Some(element) => self.element(node, element, level, inherited)?,
                None => Subtree::default(),
            }
        } else {
            // The document root's children are at its own level.
            let mut subtree = Subtree::default();
            for child in node.children().filter(Node::is_element) {
                let child = self.subtree(child, level, inherited)?;
                subtree.depths = subtree.depths.saturating_add(child.depths);
                subtree.height = subtree.height.max(child.height);
                subtree.take(child, 1);
                self.within_budget(&subtree)?;
            }
            subtree
        };
        self.within_budget(&own)?;
        self.subtrees.insert(key, Counted::Done(own));
        Ok(own)
    }

    /// The converted subtree of an SVG element.
    fn element(
        &mut self,
        node: Node<'a, '_>,
        element: Element,
        level: usize,
        inherited: usize,
    ) -> Result<Subtree, ExtensionError> {
        let here = self.context(inherited, node);
        if self.resolving > self.budget {
            return Err(too_costly(self.budget));
        }
        let styling = self.styles.get(&node.id()).copied().unwrap_or_default();
        let read = attributes(node).count() as u64;
        let mut subtree = Subtree {
            elements: 1,
            work: styling.steps,
            held_bytes: tree_bytes(element),
            read_bytes: (READ_ELEMENT_BYTES + read * READ_ATTRIBUTE_BYTES)
                .saturating_add(styling.bytes),
            height: 1,
            ..Subtree::default()
        };
        if element == Element::Use {
            if let Some(link) = self.link(node) {
                // usvg checks the copy's descendants for a `<use>` naming it.
                let checked = *self.descendants.entry(link.id()).or_insert_with(|| {
                    u64::try_from(link.descendants().count()).unwrap_or(u64::MAX)
                });
                subtree.work = subtree.work.saturating_add(checked);
                let inside = self.within(here, self.outer(here));
                self.entered.uses += 1;
                let copy = self.subtree(link, level + 1, inside);
                self.entered.uses -= 1;
                subtree.add(copy?);
            }
        } else {
            for child in node.children().filter(Node::is_element) {
                let drawn = draws_in_place(child);
                let mut child = self.subtree(child, level + 1, here)?;
                if !drawn {
                    child.servers = Default::default();
                }
                subtree.add(child);
                self.within_budget(&subtree)?;
            }
        }
        self.charge_own(node, element, &mut subtree);
        let copied = if element == Element::TextReference && in_text(node) {
            self.characters_copied(node)
        } else {
            0
        };
        let runs = Runs::of(node, element, &self.contexts[here], copied);
        self.charge_lists(element, here, runs, &mut subtree);
        self.within_budget(&subtree)?;
        if let Some(vertices) = self.vertices(node, element) {
            for marker in self.contexts[here].markers.clone() {
                let Some(marker) = node.document().get_node(marker) else {
                    continue;
                };
                if self.markers_entered.contains(&marker.id()) {
                    continue;
                }
                let outside = self.outside_context(marker);
                let inside = self.within(outside, self.outer(here));
                self.entered.markers += 1;
                self.markers_entered.push(marker.id());
                let instance = self.subtree(marker, level + 1, inside);
                self.markers_entered.pop();
                self.entered.markers -= 1;
                subtree.add_copies(instance?.converted_again(), vertices);
                let dashes = self.contexts[here].lists.dashes;
                subtree.charge_work(dashes.saturating_mul(vertices) / LENGTHS_COPIED_PER_STEP);
                self.within_budget(&subtree)?;
            }
        }
        for (target, reference) in self.referenced(node, element, inherited, here, runs) {
            if let Some(target) = node.document().get_node(target) {
                self.charge_reference(target, reference, level, here, &mut subtree)?;
            }
        }
        self.charge_scan(node, element, level, &mut subtree)?;
        Ok(subtree)
    }

    fn charge_reference(
        &mut self,
        target: Node<'a, '_>,
        reference: Reference,
        level: usize,
        here: usize,
        subtree: &mut Subtree,
    ) -> Result<(), ExtensionError> {
        subtree.charge_work(1);
        let outside = self.outside_context(target);
        let inside = self.within(outside, self.contexts[here].outer.clone());
        self.entered.references += 1;
        let counted = self.subtree(target, level + REFERENCE_LEVELS, inside);
        self.entered.references -= 1;
        let counted = counted?.converted_again();
        let kind = Element::of(target);
        let gradient = kind.is_some_and(Element::is_gradient);
        match reference {
            Reference::Copied(copies) if !gradient => subtree.add_copies(counted, copies),
            _ => {
                if self.shared.insert(target.id()) {
                    subtree.add(counted);
                } else {
                    // usvg shares it unless it comes out empty, which costs the same again.
                    subtree.pass(counted);
                }
            }
        }
        let copies = match reference {
            Reference::Copied(copies) | Reference::Shared(copies) => copies,
            Reference::Template => 0,
        };
        if gradient {
            let stops = self.stops(target);
            subtree.charge_stops(stops.count.saturating_mul(copies));
        }
        if let Some(server) = kind.and_then(Server::of).filter(|_| copies > 0) {
            subtree.servers[server as usize].uses += copies;
            if matches!(reference, Reference::Copied(_)) {
                subtree.servers[server as usize].made += copies;
            } else if self.servers_made.insert(target.id()) {
                self.servers_shared[server as usize] += 1;
            }
        }
        subtree.height = subtree.height.max(counted.height + REFERENCE_LEVELS);
        self.within_budget(subtree)
    }

    /// usvg looks through every pattern, clip path, mask and filter, and what the elements in it
    /// name, for a reference back, and starts over for each it cuts.
    fn charge_scan(
        &mut self,
        node: Node<'a, '_>,
        element: Element,
        level: usize,
        subtree: &mut Subtree,
    ) -> Result<(), ExtensionError> {
        for (_, target) in self.names(node)? {
            if let Some(target) = node.document().get_node(target) {
                let read = self.elements_read(target, level)?;
                subtree.linked = subtree.linked.saturating_add(read);
            }
        }
        let scanned: &[Property] = match element {
            Element::ClipPath => &[Property::ClipPath],
            Element::Filter => &[Property::Filter],
            Element::Mask => &[Property::Mask],
            Element::Pattern => &[Property::Fill, Property::Stroke],
            _ => return Ok(()),
        };
        let read = self.elements_read(node, level)?;
        let passed = read
            .saturating_mul(scanned.len() as u64)
            .saturating_add(subtree.linked);
        subtree.scanning = subtree
            .scanning
            .saturating_add(passed.saturating_mul(SCAN_STEPS));
        for &property in scanned {
            if self.is_named_back(node, property)? {
                return Err(ring());
            }
        }
        Ok(())
    }

    fn is_named_back(
        &mut self,
        node: Node<'a, '_>,
        property: Property,
    ) -> Result<bool, ExtensionError> {
        let Some(namers) = self.namers.get(&(property, node.id())) else {
            return Ok(false);
        };
        let mut upward = namers.clone();
        let mut named = HashSet::from([node.id()]);
        let mut visited = HashSet::new();
        let mut downward = vec![node];
        while let Some(at) = downward.pop() {
            let Some(element) = Element::of(at).filter(|_| visited.insert(at.id())) else {
                continue;
            };
            self.resolve()?;
            for (by, target) in self.names(at)? {
                if by == property {
                    named.insert(target);
                }
            }
            if element == Element::Use {
                downward.extend(self.link(at));
            } else {
                downward.extend(at.children());
            }
        }
        visited.clear();
        while let Some(at) = upward.pop() {
            if !visited.insert(at) {
                continue;
            }
            self.resolve()?;
            if named.contains(&at) {
                return Ok(true);
            }
            upward.extend(self.users.get(&at).into_iter().flatten());
            let parent = node.document().get_node(at).and_then(|at| at.parent());
            upward.extend(parent.map(|parent| parent.id()));
        }
        Ok(false)
    }

    fn resolve(&mut self) -> Result<(), ExtensionError> {
        self.resolving = self.resolving.saturating_add(1);
        if self.resolving > self.budget {
            return Err(too_costly(self.budget));
        }
        Ok(())
    }

    fn names(&mut self, node: Node<'a, '_>) -> Result<Vec<(Property, NodeId)>, ExtensionError> {
        let declarations: Vec<_> = self
            .declarations(node.id())
            .filter(|(property, _)| property.paints() || wraps(*property))
            .collect();
        let mut found = Vec::new();
        for (property, value) in declarations {
            for id in property.targets(value) {
                let targets = self.all_ids.get(id).map_or(&[][..], Vec::as_slice);
                self.resolving = self
                    .resolving
                    .saturating_add((targets.len() as u64).saturating_mul(NAME_STEPS));
                if self.resolving > self.budget {
                    return Err(too_costly(self.budget));
                }
                found.extend(targets.iter().map(|&target| (property, target)));
            }
        }
        Ok(found)
    }

    fn elements_read(&mut self, node: Node<'a, '_>, level: usize) -> Result<u64, ExtensionError> {
        if let Some(&known) = self.read.get(&node.id()) {
            return Ok(known);
        }
        if level >= self.depth_limit {
            return Err(too_deep(self.depth_limit));
        }
        self.read.insert(node.id(), 1);
        let mut elements = 1_u64;
        if Element::of(node) == Some(Element::Use) {
            if let Some(link) = self.link(node) {
                elements = elements.saturating_add(self.elements_read(link, level + 1)?);
            }
        } else {
            for child in node
                .children()
                .filter(|&child| Element::of(child).is_some())
            {
                elements = elements.saturating_add(self.elements_read(child, level + 1)?);
            }
        }
        self.read.insert(node.id(), elements);
        Ok(elements)
    }

    fn charge_own(&mut self, node: Node<'a, '_>, element: Element, subtree: &mut Subtree) {
        match element {
            Element::Path | Element::Polyline => {
                let path = self.path(node);
                subtree.charge_path(path);
                subtree.charge_work(self.strokes.curve_steps(path.wide_curves, path.curves));
            }
            Element::TextPath => {
                // A text path reads the path it follows again.
                for link in self.linked(node) {
                    subtree.charge_path(self.path(link));
                }
            }
            Element::LinearGradient | Element::RadialGradient => {
                let stops = self.stops(node);
                if stops.from_template {
                    subtree.charge_stops(stops.count);
                }
                subtree.charge_work(stops.removal_moves / STOP_MOVES_PER_STEP);
            }
            Element::Image | Element::FilterImage => {
                let bytes = values(node, "href")
                    .filter(|href| href.trim_start().starts_with("data:"))
                    .map(|href| href.len() as u64)
                    .sum::<u64>();
                subtree.charge_work(bytes / TEXT_BYTES_PER_STEP);
            }
            Element::Text => {
                // Every glyph becomes an outline, whether or not a font is registered here.
                let mut chars = characters(node);
                for inner in node.descendants() {
                    if Element::of(inner) == Some(Element::TextReference) {
                        subtree.charge_work(self.passed_to_copy(inner));
                        chars = chars.saturating_add(self.characters_copied(inner));
                    }
                }
                let pairs = chars.saturating_mul(chars) / 2;
                subtree.elements = subtree.elements.saturating_add(chars);
                subtree.hold(chars, TEXT_CHAR_BYTES);
                let steps = TEXT_CHAR_STEPS.saturating_add(self.strokes.glyph_curve_steps());
                subtree.charge_work(chars.saturating_mul(steps));
                subtree.charge_work(pairs / TEXT_PAIRS_PER_STEP);
                let mut chunks = Chunks::default();
                self.chunks(node, true, &mut chunks);
                chunks.close();
                subtree.charge_work(chunks.reshaped.saturating_mul(TEXT_RESHAPED_STEPS));
            }
            Element::Filter => {
                let inputs = node
                    .descendants()
                    .map(|primitive| {
                        values(primitive, "in").count() + values(primitive, "in2").count()
                    })
                    .sum::<usize>() as u64;
                let primitives = node.children().filter(Node::is_element).count() as u64;
                subtree.charge_work(inputs.saturating_mul(primitives) / INPUT_PAIRS_PER_STEP);
            }
            Element::BasicShape => {
                let (curves, wide) = corner_curves(node);
                subtree.charge_work(self.strokes.curve_steps(wide, curves));
            }
            Element::ClipPath
            | Element::FilterPrimitive
            | Element::Group
            | Element::Line
            | Element::Marker
            | Element::Mask
            | Element::Pattern
            | Element::Stop
            | Element::TextReference
            | Element::TextSpan
            | Element::Use => {}
        }
    }

    fn charge_lists(&self, element: Element, here: usize, runs: Runs, subtree: &mut Subtree) {
        let context = &self.contexts[here];
        let Lists {
            dashes,
            family_bytes,
            variations,
        } = context.lists;
        subtree.charge_work(context.outer.dashes / LENGTHS_COPIED_PER_STEP);
        if element.paints() || element == Element::Use {
            subtree.charge_work(dashes.saturating_mul(LENGTH_STEPS));
        }
        if element.paints() {
            let copied = dashes.saturating_mul(runs.paints());
            subtree.charge_work(copied / LENGTHS_COPIED_PER_STEP);
            subtree.hold(copied, LENGTH_BYTES);
        }
        if let Runs::Text { runs, .. } = runs {
            subtree.hold(runs, TEXT_RUN_BYTES);
            let read = family_bytes.saturating_mul(runs + 1);
            subtree.charge_work(read / FAMILY_BYTES_PER_STEP);
            subtree.hold(runs, family_bytes);
            subtree.charge_work(variations.saturating_mul(VARIATION_STEPS));
            let copied = variations.saturating_mul(TEXT_RUN_PAINTS);
            subtree.hold(copied.saturating_mul(runs), VARIATION_BYTES);
        }
        let functions = context.wrapping.functions;
        subtree.elements = subtree.elements.saturating_add(functions);
        subtree.charge_work(functions.saturating_mul(FILTER_FUNCTION_STEPS));
        subtree.hold(functions, FILTER_FUNCTION_BYTES);
        let made = &mut subtree.servers[Server::Filter as usize];
        made.uses = made.uses.saturating_add(functions);
        made.made = made.made.saturating_add(functions);
    }

    /// Refuses a subtree being counted as soon as it is past the step or element budget.
    fn within_budget(&self, subtree: &Subtree) -> Result<(), ExtensionError> {
        let spent = subtree
            .cost()
            .saturating_add(self.matching)
            .saturating_add(self.resolving);
        if spent > self.budget {
            return Err(too_costly(self.budget));
        }
        if subtree.elements > MAX_ELEMENTS {
            return Err(too_many());
        }
        if subtree.held_bytes > self.held_budget {
            return Err(too_much_held(self.held_budget));
        }
        if subtree.read_bytes > self.held_budget {
            return Err(too_much_read(self.held_budget));
        }
        Ok(())
    }

    /// The elements usvg converts in place of `node`'s references, and how each is converted.
    /// Every candidate an id could resolve to counts.
    fn referenced(
        &mut self,
        node: Node<'a, '_>,
        element: Element,
        inherited: usize,
        here: usize,
        runs: Runs,
    ) -> Vec<(NodeId, Reference)> {
        let mut found = Vec::new();
        for (_, target) in self.wrapping(node, inherited).targets {
            found.push((target, self.converted(node, target, 1)));
        }
        if element.paints() {
            let Context {
                fills,
                strokes,
                outer,
                ..
            } = self.contexts[here].clone();
            let copies = runs.paints();
            for paint in fills.into_iter().chain(strokes) {
                match paint {
                    Paint::Server(target) => {
                        found.push((target, self.converted(node, target, copies)));
                    }
                    // usvg moves an outer paint to where it is drawn, in a copy of its own.
                    Paint::Outer(property) => {
                        let targets = if property == Property::Fill {
                            &outer.fills
                        } else {
                            &outer.strokes
                        };
                        found.extend(targets.iter().map(|&target| {
                            let reference = match self.converted(node, target, copies) {
                                Reference::Shared(copies) => Reference::Copied(copies),
                                reference => reference,
                            };
                            (target, reference)
                        }));
                    }
                }
            }
        }
        let empty = node.children().all(|child| Element::of(child).is_none());
        let (accept, reference): (fn(Element) -> bool, _) = match element {
            // usvg converts a template's content again for each element without its own.
            Element::Pattern if empty => {
                (|target| target == Element::Pattern, Reference::Copied(1))
            }
            Element::Filter if empty => (|target| target == Element::Filter, Reference::Copied(1)),
            // A pattern or gradient takes what it lacks from the one it names.
            Element::Pattern | Element::LinearGradient | Element::RadialGradient => {
                (Element::is_paint_server, Reference::Template)
            }
            Element::FilterImage => (|_| true, Reference::Copied(1)),
            _ => return found,
        };
        for target in self.linked(node) {
            if Element::of(target).is_some_and(accept) {
                found.push((target.id(), reference));
            }
        }
        found
    }

    fn converted(&mut self, node: Node<'a, '_>, target: NodeId, copies: u64) -> Reference {
        let shares = node
            .document()
            .get_node(target)
            .is_some_and(|target| self.shares(target));
        if shares {
            Reference::Shared(copies)
        } else {
            Reference::Copied(copies)
        }
    }

    /// usvg shares a gradient, pattern, clip path, mask or filter between the elements that name it unless
    /// one of its units is the bounding box of the element.
    fn shares(&mut self, target: Node<'a, '_>) -> bool {
        if let Some(&known) = self.shareable.get(&target.id()) {
            return known;
        }
        let units: &[(&str, bool)] = match Element::of(target) {
            Some(Element::ClipPath) => &[("clipPathUnits", true)],
            Some(Element::Filter) => &[("filterUnits", false), ("primitiveUnits", true)],
            Some(Element::LinearGradient | Element::RadialGradient) => &[("gradientUnits", false)],
            Some(Element::Mask) => &[("maskUnits", false), ("maskContentUnits", true)],
            Some(Element::Pattern) => &[("patternUnits", false), ("patternContentUnits", true)],
            _ => &[("", false)],
        };
        let shares = units
            .iter()
            .all(|&(name, default)| self.in_user_space(target, name, default));
        self.shareable.insert(target.id(), shares);
        shares
    }

    fn in_user_space(&self, target: Node<'a, '_>, name: &str, default: bool) -> bool {
        let kind = Element::of(target);
        let gradient = kind.is_some_and(Element::is_gradient);
        let inherits = gradient || matches!(kind, Some(Element::Filter | Element::Pattern));
        let gives = |template: &Node<'_, '_>| {
            let template = Element::of(*template);
            template == kind || gradient && template.is_some_and(Element::is_gradient)
        };
        let mut visited = HashSet::new();
        let mut next = vec![target];
        while let Some(at) = next.pop() {
            if !visited.insert(at.id()) {
                continue;
            }
            let user_space = match values(at, name).next() {
                Some("userSpaceOnUse") => true,
                Some("objectBoundingBox") => false,
                Some(_) => default,
                None => {
                    let mut templates = if inherits {
                        self.linked(at)
                    } else {
                        Vec::new()
                    };
                    let named = templates.len();
                    templates.retain(gives);
                    let ends = templates.is_empty() || templates.len() < named;
                    next.extend(templates);
                    !ends || default
                }
            };
            if !user_space {
                return false;
            }
        }
        true
    }

    fn wrapping(&self, node: Node<'_, '_>, inherited: usize) -> Wrapping {
        let mut found = Wrapping::default();
        for (property, value) in self.declarations(node.id()) {
            if !wraps(property) {
                continue;
            }
            if value == "inherit" {
                let parent = &self.contexts[inherited].wrapping;
                let targets = parent.targets.iter();
                found
                    .targets
                    .extend(targets.filter(|(known, _)| *known == property));
                if property == Property::Filter {
                    found.functions = found.functions.max(parent.functions);
                }
                continue;
            }
            if property == Property::Filter {
                found.functions = found.functions.max(filter_functions(value));
            }
            for id in property.targets(value) {
                for target in self.candidates(node, id) {
                    let accepted = matches!(
                        (property, Element::of(target)),
                        (Property::Mask, Some(Element::Mask))
                            | (Property::ClipPath, Some(Element::ClipPath))
                            | (Property::Filter, Some(Element::Filter))
                    );
                    if accepted {
                        found.targets.push((property, target.id()));
                    }
                }
            }
        }
        found
    }

    fn candidates<'n, 'input: 'n>(
        &self,
        node: Node<'n, 'input>,
        id: &str,
    ) -> impl Iterator<Item = Node<'n, 'input>> {
        self.all_ids
            .get(id)
            .into_iter()
            .flatten()
            .filter_map(move |&target| node.document().get_node(target))
    }

    fn linked<'input>(&self, node: Node<'a, 'input>) -> Vec<Node<'a, 'input>> {
        let mut found = Vec::new();
        for id in links(node) {
            for target in self.candidates(node, id) {
                if !found.contains(&target) {
                    found.push(target);
                }
            }
        }
        found
    }

    fn path(&mut self, node: Node<'_, '_>) -> PathData {
        match Element::of(node) {
            Some(Element::Path) => *self.paths.entry(node.id()).or_insert_with(|| {
                values(node, "d")
                    .next()
                    .map_or_else(PathData::default, path_data)
            }),
            Some(Element::Polyline) => {
                let points = values(node, "points").next().map_or(0, points);
                PathData {
                    vertices: points,
                    points,
                    ..PathData::default()
                }
            }
            _ => PathData::default(),
        }
    }

    fn characters_copied(&mut self, node: Node<'_, '_>) -> u64 {
        let target = copied(node).and_then(|id| self.ids.get(id).copied());
        let Some(target) = target else {
            return 0;
        };
        *self.characters.entry(target).or_insert_with(|| {
            let target = node.document().get_node(target);
            target.map_or(0, characters)
        })
    }

    fn passed_to_copy(&self, node: Node<'_, '_>) -> u64 {
        let Some(id) = copied(node) else {
            return 0;
        };
        self.ids
            .get(id)
            .map_or(self.nodes, |target| target.get_usize() as u64)
    }

    fn chunks(&mut self, node: Node<'_, '_>, splits: bool, chunks: &mut Chunks) {
        if splits && self.starts_chunk(node) {
            chunks.close();
        }
        for child in node.children() {
            if child.is_text() {
                chunks.add(count_characters(child));
            } else if Element::of(child) == Some(Element::TextReference) {
                chunks.add(self.characters_copied(child));
            } else if matches!(
                Element::of(child),
                Some(Element::TextPath | Element::TextSpan)
            ) {
                // usvg drops the text of a `textPath` it cannot follow.
                let splits = splits && Element::of(child) == Some(Element::TextSpan);
                self.chunks(child, splits, chunks);
            }
        }
    }

    fn starts_chunk(&self, node: Node<'_, '_>) -> bool {
        let positioned = ["x", "y"].into_iter().any(|name| {
            let list = values(node, name).next();
            list.is_some_and(|list| numbers(list) > 0)
        });
        positioned
            && !self.text_may_vanish
            && !self.may_be_hidden.contains(&node.id())
            && node
                .children()
                .find(|child| child.is_text() || child.is_element())
                .and_then(|child| child.text().filter(|_| child.is_text()))
                .is_some_and(|text| !text.trim().is_empty())
    }

    /// Marker vertices of a shape element; `None` for other elements.
    fn vertices(&mut self, node: Node<'_, '_>, element: Element) -> Option<u64> {
        match element {
            Element::Path | Element::Polyline => Some(self.path(node).vertices),
            Element::Line => Some(2),
            Element::BasicShape => Some(SHAPE_VERTICES),
            _ => None,
        }
    }

    /// Declarations of a [`Property`] on an element by attribute, `style`, or the style sheet. Every
    /// value counts, whichever usvg would apply.
    fn declarations(&self, element: NodeId) -> impl Iterator<Item = (Property, &'a str)> {
        let styled = self.styled.get(&element).into_iter().flatten();
        self.declared
            .get(&element)
            .into_iter()
            .chain(styled.map(|&rule| &self.rules[rule]))
            .flatten()
            .copied()
    }

    fn context(&mut self, inherited: usize, node: Node<'_, '_>) -> usize {
        let declarations: Vec<_> = self.declarations(node.id()).collect();
        let positions = match Element::of(node) {
            Some(Element::Text) => positioned(node),
            Some(Element::TextSpan | Element::TextReference) => self.contexts[inherited]
                .positions
                .saturating_add(positioned(node)),
            _ => self.contexts[inherited].positions,
        };
        let from = &self.contexts[inherited];
        if declarations.is_empty()
            && from.wrapping == Wrapping::default()
            && from.positions == positions
        {
            return inherited;
        }
        let mut next = from.clone();
        next.positions = positions;
        next.wrapping = self.wrapping(node, inherited);
        let declared = |wanted: Property| {
            declarations
                .iter()
                .filter(move |(property, _)| *property == wanted)
                .map(|(_, value)| *value)
        };
        // usvg paints a decoration as the element that declares it, or as the `<text>`.
        let keeps = next.decorated;
        next.decorated |= declared(Property::Decoration).any(decorates);
        let mut resolved = 0;
        for (property, paints) in [
            (Property::Fill, &mut next.fills),
            (Property::Stroke, &mut next.strokes),
        ] {
            let mut values = declared(property).peekable();
            if values.peek().is_none() {
                continue;
            }
            if !keeps && !declared(property).any(|value| value.trim() == "inherit") {
                paints.clear();
            }
            for value in values {
                paints.extend(outer_paint(value).map(Paint::Outer));
                for id in property.targets(value) {
                    for target in self.candidates(node, id) {
                        resolved += 1;
                        if Element::of(target).is_some_and(Element::is_paint_server) {
                            paints.push(Paint::Server(target.id()));
                        }
                    }
                }
            }
            paints.sort_unstable_by_key(|paint| paint.order());
            paints.dedup();
        }
        let longest = |property: Property, inherited: u64, measure: fn(&str) -> u64| {
            declared(property)
                .map(|value| match value.trim() {
                    "inherit" => inherited,
                    _ => measure(value),
                })
                .max()
                .map_or(inherited, |longest| {
                    longest.max(if keeps { inherited } else { 0 })
                })
        };
        next.lists = Lists {
            dashes: longest(Property::Dashes, next.lists.dashes, dashes),
            family_bytes: longest(Property::FontFamily, next.lists.family_bytes, |value| {
                (value.len() as u64).saturating_add(families(value).saturating_mul(FAMILY_BYTES))
            }),
            variations: longest(Property::FontVariations, next.lists.variations, variations),
        };
        let markers = declared(Property::Marker)
            .flat_map(|value| Property::Marker.targets(value))
            .flat_map(|id| self.candidates(node, id))
            .filter(|target| Element::of(*target) == Some(Element::Marker))
            .map(|marker| marker.id());
        next.markers.extend(markers);
        next.markers.sort_unstable_by_key(|node| node.get_usize());
        next.markers.dedup();
        self.resolving = self.resolving.saturating_add(resolved);
        self.known(next)
    }

    fn known(&mut self, context: Context) -> usize {
        if let Some(&known) = self.context_ids.get(&context) {
            return known;
        }
        let index = self.contexts.len();
        self.context_ids.insert(context.clone(), index);
        self.contexts.push(context);
        index
    }

    fn outer(&self, here: usize) -> Outer {
        let context = &self.contexts[here];
        let resolved = |paints: &[Paint]| {
            if !self.names_outer_paint {
                return Vec::new();
            }
            let mut found = Vec::new();
            for paint in paints {
                match paint {
                    Paint::Server(target) => found.push(*target),
                    Paint::Outer(Property::Fill) => found.extend(&context.outer.fills),
                    Paint::Outer(_) => found.extend(&context.outer.strokes),
                }
            }
            found.sort_unstable_by_key(|node| node.get_usize());
            found.dedup();
            found
        };
        Outer {
            fills: resolved(&context.fills),
            strokes: resolved(&context.strokes),
            dashes: context.lists.dashes,
        }
    }

    fn within(&mut self, context: usize, outer: Outer) -> usize {
        if self.contexts[context].outer == outer {
            return context;
        }
        self.known(Context {
            outer,
            ..self.contexts[context].clone()
        })
    }

    /// A marker's or referenced element's content uses its own ancestors' context, not that of
    /// the element that names it.
    fn outside_context(&mut self, element: Node<'_, '_>) -> usize {
        if let Some(&known) = self.outside.get(&element.id()) {
            return known;
        }
        let ancestors: Vec<_> = element
            .ancestors()
            .skip(1)
            .filter(Node::is_element)
            .collect();
        let context = ancestors
            .into_iter()
            .rev()
            .fold(0, |context, ancestor| self.context(context, ancestor));
        self.outside.insert(element.id(), context);
        context
    }

    fn named<'input>(&self, node: Node<'a, 'input>) -> Option<Node<'a, 'input>> {
        node.document().get_node(*self.ids.get(copied(node)?)?)
    }

    /// The element a `<use>` copies. As in usvg, a `<use>` of itself, or of an element holding a
    /// `<use>` of it or of that element, is left out.
    fn link<'input>(&mut self, node: Node<'a, 'input>) -> Option<Node<'a, 'input>> {
        let link = self.named(node)?;
        if link == node {
            return None;
        }
        if !self.used_inside.contains_key(&link.id()) {
            let named = uses_inside(link)
                .filter_map(|inner| self.named(inner))
                .map(|named| named.id())
                .collect();
            self.used_inside.insert(link.id(), named);
        }
        let named = &self.used_inside[&link.id()];
        if named.contains(&node.id()) || named.contains(&link.id()) {
            return None;
        }
        Some(link)
    }

    /// The stops usvg converts for gradient `node`: its own, or those of the first gradient its
    /// `href` chain reaches that has any.
    fn stops(&mut self, node: Node<'a, '_>) -> Stops {
        if let Some(&known) = self.stops.get(&node.id()) {
            return known;
        }
        let mut visited = HashSet::new();
        let mut next = vec![node];
        let mut found = Stops::default();
        while let Some(at) = next.pop() {
            if !Element::of(at).is_some_and(Element::is_gradient) || !visited.insert(at.id()) {
                continue;
            }
            let stops: Vec<_> = at
                .children()
                .filter(|child| Element::of(*child) == Some(Element::Stop))
                .collect();
            if stops.is_empty() {
                next.extend(self.linked(at));
                continue;
            }
            found = Stops {
                count: found.count.max(stops.len() as u64),
                from_template: at != node,
                removal_moves: found.removal_moves.max(repeated_offset_moves(&stops)),
            };
        }
        self.stops.insert(node.id(), found);
        found
    }
}

#[derive(Clone, Copy)]
enum Runs {
    Shape,
    Text {
        chars: u64,
        runs: u64,
        decorated: bool,
    },
}

impl Runs {
    fn of(node: Node<'_, '_>, element: Element, context: &Context, copied: u64) -> Self {
        if !matches!(
            element,
            Element::Text | Element::TextPath | Element::TextReference | Element::TextSpan
        ) {
            return Self::Shape;
        }
        let (mut chars, mut texts) = (0_u64, 0_u64);
        for text in node.children().filter(Node::is_text) {
            chars = chars.saturating_add(count_characters(text));
            texts += 1;
        }
        if element == Element::TextReference {
            (chars, texts) = (copied, 1);
        }
        Self::Text {
            chars,
            runs: chars.min(texts.saturating_add(context.positions)),
            decorated: context.decorated,
        }
    }

    fn paints(self) -> u64 {
        match self {
            Self::Shape => 1,
            Self::Text {
                chars,
                runs,
                decorated,
            } => runs
                .saturating_mul(TEXT_RUN_PAINTS)
                .saturating_add(chars)
                .saturating_mul(if decorated { DECORATED_PAINTS } else { 1 })
                .max(1),
        }
    }
}

/// Whether usvg converts the content of `node` where it stands, not only where something names it.
fn draws_in_place(node: Node<'_, '_>) -> bool {
    let names_only = matches!(node.tag_name().name(), "defs" | "marker" | "symbol");
    !names_only && Element::of(node).and_then(Server::of).is_none()
}

fn count_characters(text: Node<'_, '_>) -> u64 {
    text.text().map_or(0, |text| text.chars().count() as u64)
}

fn characters(node: Node<'_, '_>) -> u64 {
    let texts = node.descendants().filter(Node::is_text);
    texts.map(count_characters).sum()
}

#[derive(Default)]
struct Chunks {
    chars: u64,
    spans: u64,
    reshaped: u64,
}

impl Chunks {
    fn add(&mut self, chars: u64) {
        self.chars = self.chars.saturating_add(chars);
        self.spans += 1;
    }

    fn close(&mut self) {
        let again = self.spans.saturating_sub(1).saturating_mul(self.chars);
        self.reshaped = self.reshaped.saturating_add(again);
        (self.chars, self.spans) = (0, 0);
    }
}

fn positioned(node: Node<'_, '_>) -> u64 {
    let entries = |name| values(node, name).next().map_or(0, numbers);
    entries("x").max(entries("y")).saturating_sub(1)
}

fn wraps(property: Property) -> bool {
    matches!(
        property,
        Property::ClipPath | Property::Filter | Property::Mask
    )
}

/// Stops usvg 0.47 moves while it removes the middle of every three stops at one offset, one
/// `Vec::remove` at a time, after inheriting missing offsets, scaling percentages and clamping
/// to `[0, 1]` as it does.
fn repeated_offset_moves(stops: &[Node<'_, '_>]) -> u64 {
    use std::str::FromStr as _;
    let total = stops.len() as u64;
    let mut previous = 0.0_f64;
    let mut kept: Vec<f32> = Vec::new();
    let mut moves = 0_u64;
    for (at, stop) in stops.iter().enumerate() {
        let offset = values(*stop, "offset")
            .next()
            .and_then(|value| svgtypes::Length::from_str(value).ok())
            .map_or(previous, |length| match length.unit {
                svgtypes::LengthUnit::None => length.number,
                svgtypes::LengthUnit::Percent => length.number / 100.0,
                _ => previous,
            });
        previous = offset;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "usvg narrows offsets to f32"
        )]
        let offset = (offset as f32).clamp(0.0, 1.0);
        if let [.., first, second] = kept[..]
            && same_offset(first, second)
            && same_offset(second, offset)
        {
            kept.pop();
            moves = moves.saturating_add(total - at as u64);
        }
        kept.push(offset);
    }
    moves
}

/// float-cmp's `approx_eq_ulps(4)`, which usvg uses, for offsets in `[0, 1]`.
#[expect(clippy::float_cmp, reason = "float-cmp compares exactly first")]
fn same_offset(a: f32, b: f32) -> bool {
    a == b || a.to_bits().abs_diff(b.to_bits()) <= 4
}

impl Subtree {
    fn cost(&self) -> u64 {
        self.depths
            .saturating_mul(DEPTH_STEP)
            .saturating_add(self.work)
            .saturating_add(self.scanning)
    }

    fn converted_again(self) -> Self {
        Self {
            read_bytes: 0,
            linked: 0,
            scanning: 0,
            ..self
        }
    }

    fn add(&mut self, child: Self) {
        self.add_copies(child, 1);
    }

    fn add_copies(&mut self, child: Self, copies: u64) {
        if copies == 0 {
            return;
        }
        self.depths = self.depths.saturating_add(
            child
                .depths
                .saturating_add(child.elements)
                .saturating_mul(copies),
        );
        self.take(child, copies);
        self.height = self.height.max(child.height + 1);
    }

    fn take(&mut self, child: Self, copies: u64) {
        let add = |own: &mut u64, child: u64| {
            *own = own.saturating_add(child.saturating_mul(copies));
        };
        add(&mut self.elements, child.elements);
        add(&mut self.work, child.work);
        add(&mut self.held_bytes, child.held_bytes);
        add(&mut self.read_bytes, child.read_bytes);
        add(&mut self.linked, child.linked);
        add(&mut self.scanning, child.scanning);
        for (own, child) in self.servers.iter_mut().zip(child.servers) {
            add(&mut own.uses, child.uses);
            add(&mut own.made, child.made);
        }
    }

    fn pass(&mut self, shared: Self) {
        self.charge_work(shared.cost());
        for (own, shared) in self.servers.iter_mut().zip(shared.servers) {
            own.uses = own.uses.saturating_add(shared.uses);
        }
    }

    fn charge_work(&mut self, steps: u64) {
        self.work = self.work.saturating_add(steps);
    }

    fn charge_path(&mut self, path: PathData) {
        self.charge_points(path.points);
        self.charge_work(path.steps);
    }

    fn hold(&mut self, count: u64, bytes: u64) {
        self.held_bytes = self.held_bytes.saturating_add(count.saturating_mul(bytes));
    }

    fn charge_points(&mut self, points: u64) {
        self.charge_work(points);
        self.hold(points, POINT_BYTES);
    }

    fn charge_stops(&mut self, stops: u64) {
        self.charge_work(stops);
        self.hold(stops, STOP_BYTES);
    }
}

fn too_deep(limit: usize) -> ExtensionError {
    ExtensionError::Budget(format!(
        "the SVG's elements nest more than {limit} deep with its `use` copies and references in place"
    ))
}

/// Remaining style matching steps.
struct Meter {
    left: std::cell::Cell<u64>,
    /// Whether a selector looked further than [`MAX_SELECTOR_HOPS`].
    deep: std::cell::Cell<bool>,
}

impl Meter {
    /// Returns false once the steps run out.
    fn spend(&self, steps: u64) -> bool {
        let left = self.left.get();
        self.left.set(left.saturating_sub(steps));
        left >= steps
    }
}

/// An element as usvg presents it to simplecss, counting each look. Once out of steps or hops,
/// it reports nothing further so the match ends.
struct Styled<'m, 'a, 'input> {
    node: Node<'a, 'input>,
    /// Distance from the styled element.
    hops: u32,
    meter: &'m Meter,
}

impl<'a, 'input> Styled<'_, 'a, 'input> {
    fn look(&self) -> bool {
        self.meter.spend(1)
    }

    fn next(&self, to: Option<Node<'a, 'input>>) -> Option<Self> {
        let node = to.filter(|_| self.look())?;
        if self.hops >= MAX_SELECTOR_HOPS {
            self.meter.deep.set(true);
            return None;
        }
        Some(Styled {
            node,
            hops: self.hops + 1,
            meter: self.meter,
        })
    }
}

impl simplecss::Element for Styled<'_, '_, '_> {
    fn parent_element(&self) -> Option<Self> {
        self.next(self.node.parent_element())
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        self.next(self.node.prev_sibling_element())
    }

    fn has_local_name(&self, local_name: &str) -> bool {
        self.look() && self.node.tag_name().name() == local_name
    }

    fn attribute_matches(&self, local_name: &str, operator: simplecss::AttributeOperator) -> bool {
        self.look()
            && self.node.attribute(local_name).is_some_and(|value| {
                let steps = match operator {
                    simplecss::AttributeOperator::Exists => 0,
                    simplecss::AttributeOperator::Contains(_) => {
                        value.len() as u64 / LISTED_BYTES_PER_STEP
                    }
                    simplecss::AttributeOperator::Matches(sought)
                    | simplecss::AttributeOperator::StartsWith(sought) => {
                        value.len().min(sought.len()) as u64 / TEXT_BYTES_PER_STEP
                    }
                };
                self.meter.spend(steps) && operator.matches(value)
            })
    }

    fn pseudo_class_matches(&self, class: simplecss::PseudoClass) -> bool {
        // Only `:first-child` matches a static document, as in usvg.
        self.look()
            && matches!(class, simplecss::PseudoClass::FirstChild)
            && self.node.prev_sibling_element().is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: Allowance = Allowance {
        steps: super::super::MAX_READING,
        depth: super::super::MAX_NESTING,
        held_bytes: super::super::MAX_CONVERTED_BYTES,
    };

    fn conversion(doc: &Document, allowance: Allowance) -> Result<Conversion, ExtensionError> {
        super::conversion(doc, allowance).map(|(conversion, _)| conversion)
    }

    fn parse(text: &str) -> Document<'_> {
        Document::parse(text).expect("parses")
    }

    #[test]
    fn a_use_copy_counts_where_it_is_placed() {
        let doc = parse(
            r##"<svg xmlns="http://www.w3.org/2000/svg"><defs><g id="a"><g><rect/></g></g></defs><use href="#a"/><use href="#a"/></svg>"##,
        );
        let counted = conversion(&doc, Allowance::UNBOUNDED).expect("counted");
        // svg 1, defs 2, g 3, g 4, rect 5; each use 2, its copy 3, 4, 5.
        assert_eq!(counted.depth, 5);
        // Depths below svg: defs 1, g 2, g 3, rect 4; use 1, 2, 3, 4 twice.
        let depths = (1 + 2 + 3 + 4) * 3;
        // Each use checks the 3 elements below and including what it copies.
        assert_eq!(counted.steps, depths * DEPTH_STEP + 3 * 2);
    }

    #[test]
    fn a_use_of_itself_or_an_ancestor_is_left_out() {
        let doc = parse(
            r##"<svg xmlns="http://www.w3.org/2000/svg"><g id="a"><use href="#a"/></g><use id="b" href="#b"/></svg>"##,
        );
        let counted = conversion(&doc, Allowance::UNBOUNDED).expect("counted");
        assert_eq!(counted.depth, 3);
    }

    #[test]
    fn nesting_through_use_copies_past_the_limit_is_refused() {
        let mut text =
            String::from(r#"<svg xmlns="http://www.w3.org/2000/svg"><defs><g id="a0"/>"#);
        text.extend((1..=10).map(|level| {
            format!(
                r##"<g id="a{level}">{}<use href="#a{}"/>{}</g>"##,
                "<g>".repeat(9),
                level - 1,
                "</g>".repeat(9)
            )
        }));
        text.push_str(r##"</defs><use href="#a10"/></svg>"##);
        let doc = parse(&text);
        let depth = conversion(&doc, Allowance::UNBOUNDED)
            .expect("counted")
            .depth;
        assert!(depth > 100, "{depth}");
        assert!(
            conversion(
                &doc,
                Allowance {
                    depth,
                    ..Allowance::UNBOUNDED
                }
            )
            .is_ok()
        );
        assert!(
            conversion(
                &doc,
                Allowance {
                    depth: depth - 1,
                    ..Allowance::UNBOUNDED
                }
            )
            .is_err()
        );
    }

    #[test]
    fn style_matching_is_counted_as_it_backtracks() {
        let deep = |rule: &str| {
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg"><style>{rule}</style>{}<rect/>{}</svg>"#,
                "<g>".repeat(30),
                "</g>".repeat(30)
            )
        };
        let cost = |rule: &str| {
            let text = deep(rule);
            conversion(&parse(&text), Allowance::UNBOUNDED)
                .expect("counted")
                .steps
        };
        let none = cost("");
        let simple = cost("rect{fill:red}");
        let two = cost("x g rect{fill:red}");
        let three = cost("x g g rect{fill:red}");
        assert!(
            none < simple && simple < two && two < three,
            "{none} {simple} {two} {three}"
        );
        // Each added descendant combinator multiplies the backtracking by about the depth.
        assert!(
            three - simple > 10 * (two - simple),
            "{simple} {two} {three}"
        );
        let text = deep("x g g g g g rect{fill:red}");
        assert!(
            conversion(
                &parse(&text),
                Allowance {
                    steps: 1 << 16,
                    ..Allowance::UNBOUNDED
                }
            )
            .is_err()
        );
    }

    #[test]
    fn a_marker_counts_at_each_vertex_of_each_shape_that_names_it() {
        let elements = |text: &str| {
            let doc = parse(text);
            let mut count = Count::new(Allowance::UNBOUNDED);
            count.match_styles(&doc).expect("matched");
            count.index(&doc).expect("indexed");
            count.subtree(doc.root(), 0, 0).expect("counted").elements
        };
        let svg = |body: &str| {
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg"><marker id="m"><rect/><rect/></marker>{body}</svg>"#
            )
        };
        // svg, marker, and its two rects.
        let base = 4;
        // A path of four vertices: the path, and at each vertex the marker and its two rects.
        let path = r#"d="M 0 0 L 1 1 L 2 2 Z""#;
        assert_eq!(elements(&svg(&format!("<path {path}/>"))), base + 1);
        // Each with the elements it adds besides the path: a group, or the `<defs>`, the path in
        // it, the group, and the `<use>` (a `<style>` is not converted).
        for (named, besides) in [
            (format!(r#"<path {path} marker-mid="url(#m)"/>"#), 0),
            (
                format!(r#"<path {path} style="fill:red; marker-end: url( '#m' )"/>"#),
                0,
            ),
            (
                format!("<style>path{{marker:url(#m)}}</style><path {path}/>"),
                0,
            ),
            (
                format!(r#"<g marker-start="url(#m)"><path {path}/></g>"#),
                1,
            ),
            // A copy takes the markers of where it is placed.
            (
                format!(
                    r##"<defs><path id="p" {path}/></defs><g marker-mid="url(#m)"><use href="#p"/></g>"##
                ),
                4,
            ),
        ] {
            assert_eq!(
                elements(&svg(&named)),
                base + 1 + 4 * 3 + besides,
                "{named}"
            );
        }
        // A polyline's points, a line's ends.
        assert_eq!(
            elements(&svg(
                r#"<polyline points="0,0 1,1 2,2" marker-mid="url(#m)"/>"#
            )),
            base + 1 + 3 * 3
        );
        assert_eq!(
            elements(&svg(r#"<line x2="1" marker-mid="url(#m)"/>"#)),
            base + 1 + 2 * 3
        );
        // A marker whose content names itself is not drawn inside itself; another marker is.
        assert_eq!(
            elements(
                r#"<svg xmlns="http://www.w3.org/2000/svg"><marker id="a"><line x2="1" marker-end="url(#a)"/></marker><line x2="1" marker-end="url(#a)"/></svg>"#
            ),
            // svg, marker a, its line; the line, and at its two ends a and its line.
            3 + 1 + 2 * 2
        );
    }

    #[test]
    fn markers_past_the_elements_a_tree_may_hold_are_refused() {
        let text = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg"><marker id="m">{}</marker><path d="M 0 0 {}" marker-mid="url(#m)"/></svg>"#,
            "<rect/>".repeat(100),
            "L 1 1 ".repeat(20_000)
        );
        let error = conversion(&parse(&text), Allowance::UNBOUNDED)
            .err()
            .expect("refused");
        assert!(
            error.to_string().contains("more than 1000000 elements"),
            "{error}"
        );
    }

    #[test]
    fn a_paths_arcs_are_counted_as_the_cubics_they_become() {
        let arc = |end: &str| {
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg"><path d="M 0 0 A 1 1 0 0 0 {end} 0"/></svg>"#
            )
        };
        let near = conversion(&parse(&arc("2")), Allowance::UNBOUNDED)
            .expect("counted")
            .steps;
        let far = conversion(&parse(&arc("2e29")), Allowance::UNBOUNDED)
            .expect("counted")
            .steps;
        assert!(near < 100 && far > 1 << 27, "{near} {far}");
    }

    #[test]
    fn a_selector_that_looks_too_far_is_refused() {
        let rule = format!("{}rect{{fill:red}}", "rect + ".repeat(600));
        let text = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg"><style>{rule}</style>{}</svg>"#,
            "<rect/>".repeat(700)
        );
        let error = conversion(&parse(&text), Allowance::UNBOUNDED)
            .err()
            .expect("refused");
        assert!(error.to_string().contains("looks more than 512"), "{error}");
    }

    /// Counts `text` with the full budgets, answering the result and the counter.
    fn counted(text: &str) -> (Result<Subtree, ExtensionError>, usize, usize, usize) {
        let doc = parse(text);
        let mut count = Count::new(Allowance {
            steps: super::super::MAX_READING,
            ..Allowance::UNBOUNDED
        });
        count.match_styles(&doc).expect("matched");
        count.index(&doc).expect("indexed");
        let result = count.subtree(doc.root(), 0, 0);
        (
            result,
            count.subtrees.len(),
            count.descendants.len(),
            count.outside.len(),
        )
    }

    #[test]
    fn many_use_copies_of_a_large_target_are_refused_after_few_visits() {
        let text = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg"><defs><g id="t">{}</g></defs>{}</svg>"#,
            "<rect/>".repeat(100_000),
            r##"<use href="#t"/>"##.repeat(200_000)
        );
        let (result, subtrees, descendants, _) = counted(&text);
        let error = result.err().expect("refused");
        assert!(error.to_string().contains("elements"), "{error}");
        // The target's elements, and the first few copies before the running count is past the
        // budget; its descendants are counted once.
        assert_eq!(descendants, 1);
        assert!(subtrees < 100_100, "{subtrees} subtrees counted");
    }

    #[test]
    fn a_shape_naming_many_markers_is_refused_before_it_counts_them_all() {
        use std::fmt::Write as _;
        let mut text = String::from(r#"<svg xmlns="http://www.w3.org/2000/svg"><style>"#);
        for at in 0..1000 {
            let _ = write!(text, "path{{marker-mid:url(#m{at})}}");
        }
        text.push_str("</style>");
        for at in 0..1000 {
            let _ = write!(text, r#"<marker id="m{at}"><rect/></marker>"#);
        }
        let _ = write!(
            text,
            r#"<defs><path id="p" d="M 0 0 {}"/></defs>{}</svg>"#,
            "L 1 1 ".repeat(1000),
            r##"<use href="#p"/>"##.repeat(1000)
        );
        let (result, _, _, outside) = counted(&text);
        let error = result.err().expect("refused");
        assert!(error.to_string().contains("elements"), "{error}");
        // Each marker costs its two elements at each of the path's 1001 vertices.
        assert!(outside < 1000, "{outside} markers placed");
    }

    fn held(text: &str) -> (u64, u64, usize) {
        fn walk(group: &resvg::usvg::Group, held: &mut (u64, u64, HashSet<usize>)) {
            for node in group.children() {
                match node {
                    resvg::usvg::Node::Group(group) => walk(group, held),
                    resvg::usvg::Node::Path(path) => {
                        held.0 += path.data().points().len() as u64;
                        if let Some(resvg::usvg::Paint::LinearGradient(gradient)) =
                            path.fill().map(resvg::usvg::Fill::paint)
                        {
                            held.1 += gradient.stops().len() as u64;
                            held.2.insert(std::sync::Arc::as_ptr(gradient) as usize);
                        }
                    }
                    _ => {}
                }
            }
        }
        let tree =
            resvg::usvg::Tree::from_str(text, &resvg::usvg::Options::default()).expect("converts");
        let mut held = (0, 0, HashSet::new());
        walk(tree.root(), &mut held);
        (held.0, held.1, held.2.len())
    }

    #[test]
    fn a_long_path_copied_by_use_is_charged_for_every_copy() {
        let document = |pairs: usize, copies: usize| {
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><defs><path id="p" d="M0 0 {}"/></defs>{}</svg>"#,
                "1 1 0 0 ".repeat(pairs),
                r##"<use href="#p"/>"##.repeat(copies)
            )
        };
        let small = document(25_000, 200);
        let (points, _, _) = held(&small);
        let charged = conversion(&parse(&small), Allowance::UNBOUNDED)
            .expect("counted")
            .steps;
        let large = document(125_000, 10_000);
        let refused = conversion(&parse(&large), FULL);
        assert!(
            charged >= points && refused.is_err(),
            "{points} points held by 200 copies against {charged} steps charged; \
             10,000 copies of 250,000 points: {:?}",
            refused.map(|counted| counted.steps)
        );
    }

    #[test]
    fn gradient_stops_are_charged_for_every_path_that_holds_them() {
        use std::fmt::Write as _;
        let document = |stops: u32, rects: usize| {
            let mut text = String::from(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><defs><linearGradient id="g">"#,
            );
            for at in 0..stops {
                let _ = write!(
                    text,
                    r#"<stop offset="{:.7}" stop-color="red"/>"#,
                    f64::from(at) / f64::from(stops)
                );
            }
            text.push_str("</linearGradient></defs>");
            text.push_str(&r#"<rect width="1" height="1" fill="url(#g)"/>"#.repeat(rects));
            text.push_str("</svg>");
            text
        };
        let small = document(20_000, 200);
        let (_, stops, gradients) = held(&small);
        let charged = conversion(&parse(&small), Allowance::UNBOUNDED)
            .expect("counted")
            .steps;
        let large = document(400_000, 10_000);
        let refused = conversion(&parse(&large), FULL);
        assert!(
            charged >= stops && refused.is_err(),
            "{stops} stops held in {gradients} gradients by 200 paths against {charged} steps \
             charged; 10,000 paths of 400,000 stops: {:?}",
            refused.map(|counted| counted.steps)
        );
    }

    #[test]
    fn a_use_ring_through_two_groups_is_refused() {
        let doc = parse(
            r##"<svg xmlns="http://www.w3.org/2000/svg"><defs><g id="a"><rect/><use href="#b"/></g><g id="b"><use href="#a"/></g></defs><use href="#a"/></svg>"##,
        );
        let counted = conversion(&doc, FULL);
        assert!(
            counted.is_err(),
            "accepted at depth {:?}",
            counted.map(|counted| counted.depth)
        );
    }

    #[test]
    fn a_long_path_copied_a_few_times_opens() {
        let text = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><defs><path id="p" d="M0 0 {}"/></defs>{}</svg>"#,
            "1 1 0 0 ".repeat(25_000),
            r##"<use href="#p"/>"##.repeat(20)
        );
        let counted = conversion(&parse(&text), FULL).expect("opens");
        assert!(
            counted.held_bytes >= 21 * 50_001 * POINT_BYTES,
            "{}",
            counted.held_bytes
        );
    }

    #[test]
    fn cubics_and_text_paths_are_charged_the_points_usvg_holds() {
        let held = |body: &str| {
            let text = format!(r#"<svg xmlns="http://www.w3.org/2000/svg">{body}</svg>"#);
            conversion(&parse(&text), Allowance::UNBOUNDED)
                .expect("counted")
                .held_bytes
        };
        let path = r#"<path id="p" d="M 0 0 C 1 1 2 2 3 3 C 4 4 5 5 6 6"/>"#;
        let root = held("");
        let drawn = tree_bytes(Element::Path);
        assert_eq!(held(path) - root, drawn + (1 + 2 * 3) * POINT_BYTES);
        let text = |element: &str| held(&format!("{path}<text>{element}</text>"));
        assert_eq!(
            text(r##"<textPath href="#p">a</textPath>"##) - text("<tspan>a</tspan>"),
            (1 + 2 * 3) * POINT_BYTES
        );
        assert_eq!(
            held(r#"<polygon points="0,0 1,1 2,2"/>"#) - root,
            drawn + 3 * POINT_BYTES
        );
    }

    fn gradient_document(stop: &str, stops: usize, rects: usize) -> String {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><defs><linearGradient id="g">{}</linearGradient></defs>{}</svg>"#,
            stop.repeat(stops),
            r#"<rect width="1" height="1" fill="url(#g)"/>"#.repeat(rects)
        )
    }

    #[test]
    fn a_gradient_of_a_hundred_stops_used_by_a_thousand_rects_opens() {
        use std::fmt::Write as _;
        let stops = (0..100).fold(String::new(), |mut stops, at| {
            let _ = write!(stops, r#"<stop offset="{at}%"/>"#);
            stops
        });
        let text = gradient_document("<stop/>", 1, 0)
            .replace("<stop/>", &stops)
            .replace(
                "</svg>",
                &format!(
                    "{}</svg>",
                    r#"<rect width="1" height="1" fill="url(#g)"/>"#.repeat(1000)
                ),
            );
        let counted = conversion(&parse(&text), FULL).expect("opens");
        assert!(
            counted.held_bytes >= 1000 * 100 * STOP_BYTES,
            "{}",
            counted.held_bytes
        );
    }

    #[test]
    fn stops_at_one_offset_are_refused_for_the_moves_usvg_makes_removing_them() {
        use std::fmt::Write as _;
        for stop in [
            "<stop/>",
            r#"<stop offset="2"/>"#,
            r#"<stop offset="150%"/>"#,
        ] {
            let text = gradient_document(stop, 400_000, 1);
            let error = conversion(&parse(&text), FULL).err().expect("refused");
            assert!(
                matches!(error, ExtensionError::Budget(_)),
                "{stop}: {error}"
            );
        }
        let spread = (0..4000).fold(String::new(), |mut stops, at| {
            let _ = write!(stops, r#"<stop offset="{}"/>"#, f64::from(at) / 4000.0);
            stops
        });
        let text = gradient_document("", 0, 1).replace(
            r#"<linearGradient id="g"></linearGradient>"#,
            &format!(r#"<linearGradient id="g">{spread}</linearGradient>"#),
        );
        assert!(conversion(&parse(&text), FULL).is_ok());
    }

    #[test]
    fn the_removal_moves_follow_usvgs_offsets() {
        let moves = |stops: &str| {
            let text = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg"><linearGradient id="g">{stops}</linearGradient></svg>"#
            );
            let doc = parse(&text);
            let gradient = doc
                .descendants()
                .find(|node| node.has_tag_name("linearGradient"))
                .expect("gradient");
            let stops: Vec<_> = gradient.children().filter(Node::is_element).collect();
            repeated_offset_moves(&stops)
        };
        assert_eq!(
            moves(r#"<stop offset="0.1"/><stop offset="0.5"/><stop/>"#),
            0
        );
        assert_eq!(
            moves(r#"<stop offset="0.1"/><stop offset="0.5"/><stop/><stop/><stop offset="1"/>"#),
            2
        );
        assert_eq!(
            moves(
                r#"<stop offset="50%"/><stop offset="0.5"/><stop offset="0.5"/><stop offset="2"/><stop offset="1"/><stop offset="1"/>"#
            ),
            4 + 1
        );
    }

    #[test]
    fn a_gradient_href_ring_without_stops_ends() {
        let text = r##"<svg xmlns="http://www.w3.org/2000/svg"><linearGradient id="a" href="#b"/><linearGradient id="b" href="#a"/><rect width="1" height="1" fill="url(#a)"/></svg>"##;
        let error = conversion(&parse(text), FULL).err().expect("refused");
        assert!(matches!(error, ExtensionError::Malformed(_)), "{error}");
    }

    #[test]
    fn a_gradient_charges_the_stops_its_template_gives_it() {
        let held = |body: &str| {
            let text = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg"><linearGradient id="t"><stop offset="0"/><stop offset="1"/></linearGradient>{body}</svg>"#
            );
            conversion(&parse(&text), Allowance::UNBOUNDED)
                .expect("counted")
                .held_bytes
        };
        let template = held("");
        let inheriting = held(r##"<linearGradient id="g" href="#t"/>"##);
        assert_eq!(
            inheriting - template,
            2 * STOP_BYTES + 2 * tree_bytes(Element::LinearGradient)
        );
        let painted = held(
            r##"<linearGradient id="g" href="#t"/><rect fill="url(#g)"/><rect fill="url(#g)"/>"##,
        );
        assert!(painted - inheriting >= 2 * 2 * STOP_BYTES);
    }

    #[test]
    fn a_use_of_an_element_holding_a_use_of_it_is_left_out() {
        let doc = parse(
            r##"<svg xmlns="http://www.w3.org/2000/svg"><defs><g id="g"><rect/><use href="#u"/></g></defs><use id="u" href="#g"/></svg>"##,
        );
        let counted = conversion(&doc, FULL).expect("opens");
        assert_eq!(counted.depth, 5);
    }

    #[test]
    fn a_reference_counts_in_every_spelling_usvg_reads() {
        let elements = |rect: &str, id: &str| {
            counted(&format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:z="urn:z"><mask id="{id}"><rect/><rect/><rect/></mask><rect {rect}/></svg>"#
            ))
            .0
            .expect("counted")
            .elements
        };
        let plain = elements(r#"mask="url(#m)""#, "m");
        assert!(plain > elements("", "m"), "the control counts the mask");
        let mut missed = Vec::new();
        for (rect, id) in [
            (r#"mask="url( '#m' )""#, "m"),
            (r#"mask="url(' #m')""#, "m"),
            (r#"mask="url('#m ')""#, "m"),
            (r#"mask="url('#m)x')""#, "m)x"),
            (r#"z:mask="none" mask="url(#m)""#, "m"),
            (r#"xml:mask="url(#m)""#, "m"),
        ] {
            if elements(rect, id) != plain {
                missed.push(rect);
            }
        }
        assert_eq!(
            missed,
            Vec::<&str>::new(),
            "references the model does not see"
        );
    }

    #[test]
    fn an_element_answers_to_every_id_usvg_gives_it() {
        let elements = |mask: &str, named: &str| {
            counted(&format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:z="urn:z"><mask {mask}><rect/><rect/><rect/></mask><rect mask="url(#{named})"/></svg>"#
            ))
            .0
            .expect("counted")
            .elements
        };
        let none = elements(r#"id="m""#, "other");
        let plain = elements(r#"id="m""#, "m");
        assert!(plain > none);
        for (mask, named) in [
            (r#"xml:id="m""#, "m"),
            (r#"id="m" xml:id="n""#, "m"),
            (r#"id="m" xml:id="n""#, "n"),
            (r#"xml:id="n" id="m""#, "m"),
            (r#"z:id="n" id="m""#, "m"),
        ] {
            assert_eq!(elements(mask, named), plain, "{mask} as {named}");
        }
        let copies = |id: &str| {
            counted(&format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:z="urn:z"><g {id}><rect/><rect/></g><use href="#g"/></svg>"##
            ))
            .0
            .expect("counted")
            .elements
        };
        assert_eq!(copies(r#"id="g""#), copies(r#"xml:id="g""#));
        assert_eq!(copies(r#"id="g""#), copies(r#"z:id="g" id="x""#));
    }

    #[test]
    fn the_first_href_of_a_filter_image_counts() {
        let elements = |href: &str| {
            counted(&format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"><g id="m"><rect/><rect/><rect/></g><filter id="f"><feImage {href}/></filter><rect filter="url(#f)"/></svg>"#
            ))
            .0
            .expect("counted")
            .elements
        };
        let one = elements(r##"href="#m""##);
        assert!(one > elements(""), "the control counts the group");
        assert_eq!(elements(r##"href="#m" xlink:href="#none""##), one);
        assert_eq!(elements(r##"href="#m" xlink:href="#m""##), one);
    }

    fn converted(text: &str) -> resvg::usvg::Tree {
        resvg::usvg::Tree::from_str(text, &resvg::usvg::Options::default()).expect("converts")
    }

    #[test]
    fn an_inherited_filter_template_is_counted_for_each_filter() {
        use std::fmt::Write as _;
        let (primitives, filters) = (500, 100);
        let mut text = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"><filter id="t">{}</filter>"#,
            r#"<feGaussianBlur stdDeviation="1"/>"#.repeat(primitives)
        );
        for at in 0..filters {
            let _ = write!(
                text,
                r##"<filter id="f{at}" href="#t"/><rect width="50" height="50" filter="url(#f{at})"/>"##
            );
        }
        text.push_str("</svg>");
        let materialized: usize = converted(&text)
            .filters()
            .iter()
            .map(|filter| filter.primitives().len())
            .sum();
        assert_eq!(materialized, primitives * filters);
        let elements = counted(&text).0.expect("counted").elements;
        assert!(
            elements >= materialized as u64,
            "{elements} elements counted for {materialized} primitives"
        );
    }

    #[test]
    fn a_reference_inherited_from_the_parent_is_counted_again() {
        let elements = |body: &str| {
            counted(&format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg"><mask id="m"><rect/><rect/><rect/></mask>{body}</svg>"#
            ))
            .0
            .expect("counted")
            .elements
        };
        let mask = 4;
        let alone = elements("<g><rect/></g>");
        assert_eq!(elements(r#"<g mask="url(#m)"><rect/></g>"#), alone + mask);
        assert_eq!(
            elements(r#"<g mask="url(#m)"><rect mask="inherit"/></g>"#),
            alone + 2 * mask
        );
        assert_eq!(
            elements(
                r##"<defs><g id="g" mask="inherit"><rect mask="inherit"/></g></defs><use mask="url(#m)" href="#g"/>"##
            ),
            elements(r##"<defs><g id="g"><rect/></g></defs><use href="#g"/>"##) + 3 * mask
        );
    }

    #[test]
    fn a_pattern_is_charged_for_every_shape_it_paints() {
        let pattern = |attributes: &str, rects: usize| {
            counted(&format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg"><defs><pattern id="p" width="1" height="1" {attributes}><rect/><rect/><rect/><rect/></pattern><pattern id="t" patternUnits="userSpaceOnUse"/></defs>{}</svg>"#,
                r#"<rect width="1" height="1" fill="url(#p)"/>"#.repeat(rects)
            ))
            .0
            .expect("counted")
            .elements
        };
        for (copied, elements) in [
            ("", 5),
            (
                r#"patternUnits="userSpaceOnUse" patternContentUnits="objectBoundingBox""#,
                5,
            ),
            (r##"href="#t" patternUnits="objectBoundingBox""##, 6),
        ] {
            assert_eq!(
                pattern(copied, 10) - pattern(copied, 1),
                9 * (1 + elements),
                "{copied}"
            );
        }
        for shared in [r#"patternUnits="userSpaceOnUse""#, r##"href="#t""##] {
            assert_eq!(pattern(shared, 10) - pattern(shared, 1), 9, "{shared}");
        }
    }

    #[test]
    fn a_clip_path_mask_or_filter_is_charged_for_every_element_unless_usvg_shares_it() {
        let elements = |target: &str, name: &str, uses: usize| {
            counted(&format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg">{target}{}</svg>"#,
                format!(r#"<rect {name}="url(#t)"/>"#).repeat(uses)
            ))
            .0
            .expect("counted")
            .elements
        };
        for (target, name, copied) in [
            (r#"<clipPath id="t"><rect/></clipPath>"#, "clip-path", false),
            (
                r#"<clipPath id="t" clipPathUnits="objectBoundingBox"><rect/></clipPath>"#,
                "clip-path",
                true,
            ),
            (r#"<mask id="t"><rect/></mask>"#, "mask", true),
            (
                r#"<mask id="t" maskUnits="userSpaceOnUse"><rect/></mask>"#,
                "mask",
                false,
            ),
            (
                r##"<mask id="t" href="#u"><rect/></mask><mask id="u" maskUnits="userSpaceOnUse"/>"##,
                "mask",
                true,
            ),
            (r#"<filter id="t"><feFlood/></filter>"#, "filter", true),
            (
                r##"<filter id="t" href="#u"><feFlood/></filter><filter id="u" filterUnits="userSpaceOnUse"/>"##,
                "filter",
                false,
            ),
        ] {
            assert_eq!(
                elements(target, name, 10) - elements(target, name, 1),
                9 * if copied { 3 } else { 1 },
                "{target}"
            );
        }
    }

    #[test]
    fn a_pattern_without_content_converts_its_templates_again() {
        let elements = |patterns: usize| {
            let named = (0..patterns).fold(String::new(), |named, at| {
                named + &format!(r##"<pattern id="p{at}" href="#t"/><rect fill="url(#p{at})"/>"##)
            });
            counted(&format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg"><pattern id="t" patternUnits="userSpaceOnUse"><rect/><rect/></pattern>{named}</svg>"#
            ))
            .0
            .expect("counted")
            .elements
        };
        assert_eq!(elements(10) - elements(1), 9 * (2 + 1 + 2 * 3));
    }

    fn held_bytes(body: &str) -> u64 {
        let text = format!(r#"<svg xmlns="http://www.w3.org/2000/svg">{body}</svg>"#);
        conversion(&parse(&text), Allowance::UNBOUNDED)
            .expect("counted")
            .held_bytes
    }

    #[test]
    fn an_inherited_dash_list_is_charged_for_every_stroke() {
        let held = |style: &str, entries: u64| {
            let dashes = "1 ".repeat(usize::try_from(entries).expect("fits"));
            held_bytes(&format!(
                "<style>{}</style>{}{}</g>",
                style.replace("DASHES", &dashes),
                if style.is_empty() {
                    format!(r#"<g stroke="red" stroke-dasharray="{dashes}">"#)
                } else {
                    r#"<g stroke="red">"#.to_owned()
                },
                r#"<path d="M0 0h9"/>"#.repeat(200)
            ))
        };
        for style in [
            "",
            "path{stroke-dasharray:DASHES}",
            "g{stroke-dasharray:DASHES}",
        ] {
            let entries = if style.is_empty() {
                100_000
            } else {
                10_000_u64
            };
            assert!(
                held(style, entries) >= held(style, 10) + 200 * LENGTH_BYTES * (entries - 10),
                "{style}"
            );
        }
        assert_eq!(
            held("", 11) - held("", 10),
            200 * 12 * LENGTH_BYTES,
            "usvg doubles an odd list"
        );
    }

    #[test]
    fn an_inherited_font_list_is_charged_for_every_text() {
        let held = |list: &str| {
            held_bytes(&format!(
                r"<g {list}>{}</g>",
                "<text><tspan>a</tspan></text>".repeat(200)
            ))
        };
        let families = |count: usize| {
            held(&format!(
                r#"font-family="{}""#,
                vec!["serif"; count].join(",")
            ))
        };
        assert!(families(10_000) >= families(10) + 200 * FAMILY_BYTES * 9_990);
        let shorthand = |count: usize| {
            held(&format!(
                r#"style="font: 12px {}""#,
                vec!["serif"; count].join(",")
            ))
        };
        assert!(shorthand(10_000) >= shorthand(10) + 200 * FAMILY_BYTES * 9_990);
        let variations = |count: usize| {
            held(&format!(
                r#"font-variation-settings="{}""#,
                vec!["'wght' 1"; count].join(",")
            ))
        };
        assert!(variations(10_000) >= variations(10) + 200 * VARIATION_BYTES * 9_990);
    }

    #[test]
    fn filter_functions_are_charged_for_every_element_they_filter() {
        let held = |functions: usize| {
            held_bytes(&format!(
                "<style>path{{filter:{}}}</style>{}",
                "blur(1) ".repeat(functions),
                r#"<path d="M0 0h9"/>"#.repeat(200)
            ))
        };
        assert_eq!(held(1_000) - held(10), 200 * 990 * FILTER_FUNCTION_BYTES);
    }

    #[test]
    fn context_paints_are_charged_where_a_marker_copies_them() {
        use std::fmt::Write as _;
        let stops = (0..2000).fold(String::new(), |mut stops, at| {
            let _ = write!(stops, r#"<stop offset="{}"/>"#, f64::from(at) / 2000.0);
            stops
        });
        let gradient = format!(
            r#"<linearGradient id="g" gradientUnits="userSpaceOnUse">{stops}</linearGradient>"#
        );
        for body in [
            format!(
                r#"<marker id="m" overflow="visible" markerUnits="userSpaceOnUse"><rect width="1" height="1" fill="context-stroke"/></marker><path d="M0 0 {}" stroke="url(#g)" fill="none" marker-mid="url(#m)"/>"#,
                "L1 1 ".repeat(50)
            ),
            format!(
                r#"<defs><rect id="r" width="1" height="1" fill="context-fill"/></defs>{}"#,
                r##"<use href="#r" fill="url(#g)"/>"##.repeat(50)
            ),
            format!(
                r##"<defs><g id="r"><use href="#s"/></g><rect id="s" width="1" height="1"/></defs><g fill="context-stroke" stroke="url(#g)">{}</g>"##,
                r##"<use href="#r"/>"##.repeat(50)
            ),
        ] {
            let text = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">{gradient}{body}</svg>"#
            );
            let materialized = held(&text).1;
            assert!(materialized >= 49 * 2000, "{materialized}: {body}");
            let charged = counted(&text).0.expect("counted").held_bytes;
            assert!(
                charged >= materialized * STOP_BYTES,
                "{charged} bytes charged for {materialized} stops: {body}"
            );
        }
    }

    #[test]
    fn a_shared_pattern_behind_a_context_paint_is_charged_for_each_copy() {
        let elements = |uses: usize| {
            counted(&format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg"><pattern id="p" patternUnits="userSpaceOnUse"><rect/><rect/></pattern><defs><rect id="r" fill="context-fill"/></defs><g fill="url(#p)">{}</g></svg>"#,
                r##"<use href="#r"/>"##.repeat(uses)
            ))
            .0
            .expect("counted")
            .elements
        };
        assert_eq!(elements(10) - elements(1), 9 * (2 + 3));
    }

    #[test]
    fn a_text_keeps_a_paint_for_each_run_and_decoration() {
        let stops = |text: &str| {
            let body = format!(
                r#"<linearGradient id="g"><stop/><stop offset="1"/></linearGradient><rect fill="url(#g)"/>{text}"#
            );
            held_bytes(&body) - held_bytes(&body.replace(text, &text.replace("url(#g)", "red")))
        };
        let copies = 2 * STOP_BYTES;
        assert_eq!(stops(r#"<text fill="url(#g)">ab</text>"#), (2 + 2) * copies);
        assert_eq!(
            stops(r#"<text x="1 2 3" fill="url(#g)">ab</text>"#),
            (2 * 2 + 2) * copies
        );
        assert_eq!(
            stops(r#"<text><a fill="url(#g)">ab</a></text>"#),
            (2 + 2) * copies
        );
        assert_eq!(
            stops(r#"<g text-decoration="underline"><text fill="url(#g)">ab</text></g>"#),
            DECORATED_PAINTS * (2 + 2) * copies
        );
        assert_eq!(
            stops(
                r#"<text fill="url(#g)" text-decoration="underline"><tspan fill="red">ab</tspan></text>"#
            ),
            (1 + DECORATED_PAINTS * (2 + 2)) * copies
        );
    }

    fn refused(text: &str) -> String {
        let error = conversion(&parse(text), FULL).err().expect("refused");
        error.to_string()
    }

    fn styled(sheet: &str, body: &str) -> String {
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg"><style>{sheet}</style>{body}</svg>"#)
    }

    #[test]
    fn styles_are_charged_for_the_text_read_again_at_each_declaration() {
        let steps = "takes more than 134217728 steps";
        let sheet = |rules: usize| styled(&"a{b:c}".repeat(rules), "");
        assert!(conversion(&parse(&sheet(1_000)), FULL).is_ok());
        let error = refused(&sheet(100_000));
        assert!(error.contains(steps), "{error}");
        let attribute = |declarations: usize, uses: usize| {
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg"><rect id="r" style="{}"/>{}</svg>"#,
                "fill:red;".repeat(declarations),
                r##"<use href="#r"/>"##.repeat(uses)
            )
        };
        assert!(conversion(&parse(&attribute(100, 100)), FULL).is_ok());
        for (declarations, uses) in [(100_000, 0), (1_000, 1_000)] {
            let error = refused(&attribute(declarations, uses));
            assert!(error.contains(steps), "{error}");
        }
    }

    #[test]
    fn styles_are_charged_for_the_copies_made_of_them() {
        let bytes = "take more than 268435456 bytes to read";
        let selectors = |selectors: usize, declarations: usize| {
            styled(
                &format!(
                    "{}a{{{}}}",
                    "a,".repeat(selectors),
                    "b:c;\n".repeat(declarations)
                ),
                "",
            )
        };
        assert!(conversion(&parse(&selectors(100, 100)), FULL).is_ok());
        let error = refused(&selectors(5_000, 5_000));
        assert!(error.contains(bytes), "{error}");
        let values = |length: usize| {
            styled(
                &format!("rect{{fill:{}}}", "a".repeat(length)),
                &"<rect/>".repeat(1_000),
            )
        };
        assert!(conversion(&parse(&values(100)), FULL).is_ok());
        let error = refused(&values(1 << 20));
        assert!(error.contains(bytes), "{error}");
        let class = |names: usize| {
            styled(
                &".a{fill:red}\n".repeat(1_000),
                &format!(r#"<rect class="{}"/>"#, "b ".repeat(names)),
            )
        };
        assert!(conversion(&parse(&class(10)), FULL).is_ok());
        let error = refused(&class(1_000_000));
        assert!(error.contains("steps"), "{error}");
    }

    #[test]
    fn attributes_are_charged_for_every_use_copy() {
        let read = |uses: usize| {
            let text = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg"><rect id="r" x="1" y="1" fill="red"/>{}</svg>"#,
                r##"<use href="#r"/>"##.repeat(uses)
            );
            counted(&text).0.expect("counted").read_bytes
        };
        assert_eq!(
            read(10) - read(1),
            9 * (2 * READ_ELEMENT_BYTES + (1 + 4) * READ_ATTRIBUTE_BYTES)
        );
    }

    #[test]
    fn text_is_charged_for_every_span_shaped_with_it() {
        let reshaped = |head: &str, text: &str| {
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg">{head}<text>{text}</text></svg>"#
            );
            let doc = parse(&svg);
            let mut count = Count::new(Allowance::UNBOUNDED);
            count.match_styles(&doc).expect("matched");
            count.index(&doc).expect("indexed");
            let text = doc
                .descendants()
                .find(|node| Element::of(*node) == Some(Element::Text))
                .expect("a text");
            let mut chunks = Chunks::default();
            count.chunks(text, true, &mut chunks);
            chunks.close();
            chunks.reshaped
        };
        let apart = r#"<tspan x="1">ab</tspan><tspan>c</tspan><tspan y="2">de</tspan>f"#;
        assert_eq!(reshaped("", "abcdef"), 0);
        assert_eq!(reshaped("", "<tspan>ab</tspan><tspan>c</tspan>def"), 2 * 6);
        assert_eq!(reshaped("", apart), 3 + 3);
        assert_eq!(reshaped("<style>tspan{font-size:9px}</style>", apart), 6);
        for whole in [
            apart.replace("y=\"2\"", "y=\"\""),
            apart.replace("y=\"2\"", "y=\"2\" display=\"none\""),
            apart.replace("y=\"2\"", "y=\"2\" style=\"transform:scale(0)\""),
            apart.replace("y=\"2\"", "y=\"2\" systemLanguage=\"xx\""),
            apart.replace("<tspan y=\"2\">", "<tspan y=\"2\"><title/> "),
            apart.replace(
                "<tspan y=\"2\">de</tspan>",
                "<textPath><tspan y=\"2\">de</tspan></textPath>",
            ),
        ] {
            let spaces = whole.matches("> ").count() as u64;
            assert_eq!(reshaped("", &whole), 3 * (6 + spaces), "{whole}");
        }
        for head in [
            "<style>tspan{display:none}</style>",
            "<style>text{font:0 a}</style>",
            r#"<g font-size="50%"/>"#,
        ] {
            assert_eq!(reshaped(head, apart), 3 * 6, "{head}");
        }

        let spans = |start: &str, spans: usize| {
            let text = format!("<text>{}</text>", start.repeat(spans));
            conversion(&parse(&styled("", &text)), FULL)
        };
        assert!(spans(r#"<tspan x="1">abcdefghij</tspan>"#, 1_000).is_ok());
        assert!(spans("<tspan>a</tspan>", 1_000).is_ok());
        assert!(spans("<tspan>a</tspan>", 2_000).is_err());
    }

    #[test]
    fn a_tref_is_charged_for_what_it_copies_and_passes() {
        let steps = |inner: &str| {
            let text = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg">{}<g id="last">ab<title>cd</title></g><text>{inner}</text></svg>"#,
                "<g/>".repeat(100_000)
            );
            conversion(&parse(&text), Allowance::UNBOUNDED)
                .expect("counted")
                .steps
        };
        let copies = r##"<tref href="#last"/>"##.repeat(200);
        let passed = steps(&copies) - steps(&"<tspan>abcd</tspan>".repeat(200));
        assert!((20_000_000..20_100_000).contains(&passed), "{passed}");
        let missing = steps(r##"<tref href="#none"/>"##) - steps("<tref/>");
        assert_eq!(missing, 100_000 + 8);
    }
}
