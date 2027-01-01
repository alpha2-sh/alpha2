//! Rewrites styles that simplecss 0.2 and usvg 0.47 pass over to what they read.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::ops::Range;
use std::str::FromStr as _;

use resvg::usvg::roxmltree::{Document, Node};
use svgtypes::{Color, Length, LengthUnit, Transform};

use super::css::{Statement, statements, until, whole_declarations};
use super::document::Styles;
use super::names::Element;
use super::unread::is_sized_by;

const MAX_VALUE_BYTES: usize = 4_096;
const MAX_VARIABLES_IN_A_ROW: usize = 32;

#[derive(Default)]
struct Edits(Vec<(Range<usize>, String)>);

impl Edits {
    fn replace(&mut self, range: Range<usize>, text: impl Into<String>) {
        self.0.push((range, text.into()));
    }

    fn applied(mut self, text: &str) -> Option<String> {
        if self.0.is_empty() {
            return None;
        }
        self.0.sort_by_key(|(range, _)| range.start);
        let added: usize = self.0.iter().map(|(_, new)| new.len()).sum();
        let mut edited = String::with_capacity(text.len() + added);
        let mut at = 0;
        for (range, new) in self.0 {
            edited.push_str(&text[at..range.start]);
            edited.push_str(&new);
            at = range.end;
        }
        edited.push_str(&text[at..]);
        Some(edited)
    }
}

pub(super) fn spelled_out(doc: &Document<'_>, limit: usize) -> Result<Option<String>, TooLong> {
    let mut variables = Variables::of(doc, limit);
    let mut edits = Edits::default();
    for node in editable(doc) {
        if let Some(sheet) = sheet(node) {
            let text = sheet_text(sheet, &mut variables);
            if let Some((text, range)) = text.zip(content(node)) {
                edits.replace(range, escaped(&text));
            }
        }
        if Element::of(node).is_none() {
            continue;
        }
        for attribute in node.attributes() {
            let (name, value) = (attribute.name(), attribute.value());
            let new = if name == "style" && attribute.namespace().is_none() {
                let mut block = Edits::default();
                spell_block(value, 0..value.len(), &mut variables, &mut block);
                block.applied(value)
            } else if takes_colors(name) || value.contains("var(") {
                spelled(name, value, &mut variables).map(|(_, value)| value)
            } else {
                None
            };
            if let Some((new, range)) = new.zip(quoted(doc, attribute.range_value())) {
                edits.replace(range, escaped(&new));
            }
        }
    }
    if variables.left == 0 {
        return Err(TooLong);
    }
    Ok(edits.applied(doc.input_text()))
}

pub(super) struct TooLong;

pub(super) fn sizes_shapes(doc: &Document<'_>) -> bool {
    let sizes = |text: &str, block: Range<usize>, tag: Option<&str>| {
        whole_declarations(text, block).any(|(_, one)| {
            let name = &text[one.name];
            tag.map_or_else(
                || SIZED.iter().any(|tag| is_sized_by(tag, name)),
                |tag| is_sized_by(tag, name),
            )
        })
    };
    doc.descendants().any(|node| {
        let styled = node
            .attribute("style")
            .is_some_and(|style| sizes(style, 0..style.len(), Some(node.tag_name().name())));
        styled
            || sheet(node)
                .is_some_and(|sheet| blocks(sheet).any(|(_, block)| sizes(sheet, block, None)))
    })
}

const SIZED: [&str; 5] = ["circle", "ellipse", "image", "path", "rect"];

pub(super) fn sized<'a>(doc: &'a Document<'_>, styles: &Styles<'a>) -> Option<String> {
    let text = doc.input_text();
    let mut edits = Edits::default();
    for node in editable(doc).filter(|node| Element::of(*node).is_some()) {
        let mut added = String::new();
        for declared in styles.declared(node) {
            if !declared.styled
                || !is_sized_by(node.tag_name().name(), declared.name)
                || is_page_share(node, declared.value)
            {
                continue;
            }
            let Some(value) = geometry(declared.name, declared.value) else {
                continue;
            };
            let known = node
                .attributes()
                .find(|known| known.name() == declared.name && known.namespace().is_none());
            match known {
                Some(known) if known.value() == value => {}
                Some(known) => {
                    if let Some(range) = quoted(doc, known.range_value()) {
                        edits.replace(range, escaped(value));
                    }
                }
                None => {
                    let _ = write!(added, " {}=\"{}\"", declared.name, escaped(value));
                }
            }
        }
        if !added.is_empty() {
            let start = node.range().start;
            let name = text[start..]
                .find(|next: char| next.is_ascii_whitespace() || matches!(next, '/' | '>'));
            if let Some(name) = name {
                edits.replace(start + name..start + name, added);
            }
        }
    }
    edits.applied(text)
}

pub(super) fn is_page_share(node: Node<'_, '_>, value: &str) -> bool {
    node.parent_element().is_none() && value.trim_end().ends_with('%')
}

pub(super) fn geometry<'v>(name: &str, value: &'v str) -> Option<&'v str> {
    let value = value.trim();
    if name == "d" {
        if value == "none" {
            return Some("");
        }
        let data = value.strip_prefix("path(")?.strip_suffix(')')?.trim();
        let quote = data
            .chars()
            .next()
            .filter(|first| matches!(first, '"' | '\''))?;
        let data = data[1..].strip_suffix(quote)?;
        return (!data.contains(['\\', quote])).then_some(data);
    }
    let length = Length::from_str(value).ok()?;
    (length.unit != LengthUnit::None || length.number == 0.0).then_some(value)
}

// The ranges roxmltree 0.21 gives for what an entity holds lie in the document type.
fn editable<'a, 'input>(
    doc: &'a Document<'input>,
) -> impl Iterator<Item = Node<'a, 'input>> + use<'a, 'input> {
    let root = doc.root_element().range().start;
    doc.descendants()
        .filter(move |node| node.is_element() && node.range().start >= root)
}

fn sheet<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    let read =
        node.has_tag_name("style") && matches!(node.attribute("type"), None | Some("text/css"));
    read.then(|| node.text()).flatten()
}

fn blocks(sheet: &str) -> impl Iterator<Item = (Range<usize>, Range<usize>)> + '_ {
    statements(sheet).filter_map(|statement| match statement {
        Statement::At(_) => None,
        Statement::Rule { selectors, block } => Some((selectors, block)),
    })
}

fn sheet_text(sheet: &str, variables: &mut Variables<'_>) -> Option<String> {
    let mut edits = Edits::default();
    for (_, block) in blocks(sheet) {
        spell_block(sheet, block, variables, &mut edits);
    }
    edits.applied(sheet)
}

fn spell_block(text: &str, block: Range<usize>, variables: &mut Variables<'_>, edits: &mut Edits) {
    for (whole, one) in whole_declarations(text, block) {
        let (name, value) = (&text[one.name.clone()], &text[one.value.clone()]);
        if name.starts_with("--") {
            edits.replace(whole, "");
        } else if let Some((new_name, new_value)) = spelled(name, value, variables) {
            if new_name != name {
                edits.replace(one.name, new_name);
            }
            edits.replace(one.value, new_value);
        }
    }
}

fn content(node: Node<'_, '_>) -> Option<Range<usize>> {
    let whole = node.range();
    let text = &node.document().input_text()[whole.clone()];
    let mut quote = None;
    let open = text.bytes().position(|byte| match (quote, byte) {
        (None, b'"' | b'\'') => {
            quote = Some(byte);
            false
        }
        (Some(open), byte) => {
            if open == byte {
                quote = None;
            }
            false
        }
        (None, byte) => byte == b'>',
    })?;
    let close = text.rfind("</")?;
    (open < close).then(|| whole.start + open + 1..whole.start + close)
}

// roxmltree 0.21 counts the name and the spaces before a value in 16 and 8 bits.
fn quoted(doc: &Document<'_>, value: Range<usize>) -> Option<Range<usize>> {
    let text = doc.input_text().as_bytes();
    let quotes = (
        *text.get(value.start.checked_sub(1)?)?,
        *text.get(value.end)?,
    );
    matches!(quotes, (b'"', b'"') | (b'\'', b'\'')).then_some(value)
}

fn escaped(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for next in text.chars() {
        match next {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            _ => escaped.push(next),
        }
    }
    escaped
}

#[derive(Clone)]
enum Variable<'a> {
    Set(&'a str),
    Resolved(String),
    Unclear,
}

struct Variables<'a> {
    known: HashMap<&'a str, Variable<'a>>,
    left: usize,
}

impl<'a> Variables<'a> {
    fn of(doc: &'a Document<'_>, limit: usize) -> Self {
        let root = doc.root_element();
        let mut found = HashMap::<&str, (&str, bool, bool)>::new();
        let mut define = |text: &'a str, block: Range<usize>, on_root: bool| {
            for (_, one) in whole_declarations(text, block) {
                let (name, value) = (&text[one.name], &text[one.value]);
                if name.starts_with("--") {
                    found
                        .entry(name)
                        .and_modify(|(known, same, rooted)| {
                            *same &= *known == value;
                            *rooted |= on_root;
                        })
                        .or_insert((value, true, on_root));
                }
            }
        };
        for node in doc.descendants().filter(Node::is_element) {
            if let Some(sheet) = sheet(node) {
                for (selectors, block) in blocks(sheet) {
                    let on_root = super::css::split(sheet, selectors, b',')
                        .any(|one| matches!(&sheet[one], ":root" | "svg" | "svg:root" | "*"));
                    define(sheet, block, on_root);
                }
            }
            if let Some(style) = node.attribute("style") {
                define(style, 0..style.len(), node == root);
            }
        }
        Self {
            left: limit.saturating_add(1),
            known: found
                .into_iter()
                .map(|(name, (value, same, rooted))| {
                    let clear = same && rooted;
                    (
                        name,
                        if clear {
                            Variable::Set(value)
                        } else {
                            Variable::Unclear
                        },
                    )
                })
                .collect(),
        }
    }

    fn substitute(&mut self, value: &str, left: usize) -> Option<String> {
        let mut new = String::new();
        let mut at = 0;
        while let Some(found) = value[at..].find("var(") {
            let open = at + found + "var(".len();
            let close = until(value, open..value.len(), b")");
            let comma = until(value, open..close, b",");
            new.push_str(&value[at..at + found]);
            let name = value[open..comma].trim();
            let fallback = value.get(comma + 1..close);
            let resolved = self.resolved(name, fallback, left.checked_sub(1)?)?;
            self.left = self.left.saturating_sub(resolved.len());
            new.push_str(&resolved);
            if new.len() > MAX_VALUE_BYTES || self.left == 0 {
                return None;
            }
            at = (close + 1).min(value.len());
        }
        new.push_str(&value[at..]);
        (new.len() <= MAX_VALUE_BYTES).then_some(new)
    }

    fn resolved(&mut self, name: &str, fallback: Option<&str>, left: usize) -> Option<String> {
        let value = match self.known.get_mut(name) {
            None | Some(Variable::Set("initial")) => {
                return self.substitute(fallback?.trim(), left);
            }
            Some(Variable::Unclear) => return None,
            Some(Variable::Resolved(value)) => return Some(value.clone()),
            Some(known) => match std::mem::replace(known, Variable::Unclear) {
                Variable::Set(value) => value,
                other => {
                    *known = other;
                    return None;
                }
            },
        };
        let value = self.substitute(value, left)?;
        if let Some(known) = self.known.get_mut(name) {
            *known = Variable::Resolved(value.clone());
        }
        Some(value)
    }
}

fn takes_colors(name: &str) -> bool {
    matches!(
        name,
        "background"
            | "background-color"
            | "color"
            | "fill"
            | "filter"
            | "flood-color"
            | "lighting-color"
            | "stop-color"
            | "stroke"
    )
}

fn spelled<'n>(
    name: &'n str,
    value: &str,
    variables: &mut Variables<'_>,
) -> Option<(&'n str, String)> {
    let mut new = None;
    if value.contains("var(") {
        new = Some(variables.substitute(value, MAX_VARIABLES_IN_A_ROW)?);
    }
    let now = new.as_deref().unwrap_or(value);
    if takes_colors(name) {
        new = legacy_colors(now).or(new);
    } else if name == "transform" {
        new = transform(now).or(new);
    }
    let now = new.as_deref().unwrap_or(value).trim();
    if name == "background" && (now == "none" || Color::from_str(now).is_ok()) {
        return Some(("background-color", now.to_owned()));
    }
    new.map(|value| (name, value))
}

fn legacy_colors(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut edits = Edits::default();
    let (mut at, mut depth) = (0, 0_usize);
    while at < bytes.len() {
        match bytes[at] {
            b'"' | b'\'' => at = super::css::string_end(bytes, at) + 1,
            b'#' | b'a'..=b'z' | b'A'..=b'Z' | b'-' | b'_' | b'0'..=b'9' | b'.' => {
                let end = value[at + 1..]
                    .find(|next: char| {
                        next.is_ascii() && !next.is_ascii_alphanumeric() && !"-_.".contains(next)
                    })
                    .map_or(value.len(), |length| at + 1 + length);
                let word = value[at..end].to_ascii_lowercase();
                let close = (bytes.get(end) == Some(&b'('))
                    .then(|| until(value, end + 1..value.len(), b")"));
                match (word.as_str(), close) {
                    ("rebeccapurple", None) => edits.replace(at..end, "#663399"),
                    ("rgb" | "rgba" | "hsl" | "hsla" | "hwb", Some(close))
                        if close < value.len() =>
                    {
                        let whole = at..close + 1;
                        let read = depth == 0 && Color::from_str(&value[whole.clone()]).is_ok();
                        let color = color(&word, &value[end + 1..close]).filter(|_| !read);
                        if let Some(color) = color {
                            edits.replace(whole, hex(color));
                        }
                        at = close + 1;
                        continue;
                    }
                    ("url", Some(close)) => {
                        at = close + 1;
                        continue;
                    }
                    _ => {}
                }
                at = end;
            }
            byte => {
                match byte {
                    b'(' => depth += 1,
                    b')' => depth = depth.saturating_sub(1),
                    _ => {}
                }
                at += 1;
            }
        }
    }
    edits.applied(value)
}

fn hex(color: Color) -> String {
    let Color {
        red,
        green,
        blue,
        alpha,
    } = color;
    if alpha == u8::MAX {
        format!("#{red:02x}{green:02x}{blue:02x}")
    } else {
        format!("#{red:02x}{green:02x}{blue:02x}{alpha:02x}")
    }
}

fn color(function: &str, arguments: &str) -> Option<Color> {
    let (parts, alpha) = match arguments.split_once('/') {
        Some((parts, alpha)) => (parts, Some(alpha.trim())),
        None => match arguments.rsplit_once(',') {
            Some((parts, alpha)) if parts.matches(',').count() == 2 => (parts, Some(alpha.trim())),
            _ => (arguments, None),
        },
    };
    let separators = |next: char| next.is_ascii_whitespace() || next == ',';
    let parts = parts
        .split(separators)
        .filter(|part| !part.is_empty())
        .map(part)
        .collect::<Option<Vec<_>>>()?;
    let [first, second, third] = <[_; 3]>::try_from(parts).ok()?;
    let alpha = match alpha.map(part) {
        None => 1.0,
        Some(Some((alpha, "%"))) => alpha / 100.0,
        Some(Some((alpha, ""))) => alpha,
        Some(_) => return None,
    };
    let color = if function.starts_with("rgb") {
        let channel = |(value, unit)| match unit {
            "%" => Some(byte(value / 100.0)),
            "" => Some(byte(value / 255.0)),
            _ => None,
        };
        Color::new_rgb(channel(first)?, channel(second)?, channel(third)?)
    } else {
        let hue = first.0 * degrees(first.1)?;
        let share = |(value, unit): (f64, &str)| {
            matches!(unit, "" | "%").then(|| (value / 100.0).clamp(0.0, 1.0))
        };
        let (second, third) = (share(second)?, share(third)?);
        if function.starts_with("hsl") {
            let text = format!("hsl({hue},{}%,{}%)", second * 100.0, third * 100.0);
            Color::from_str(&text).ok()?
        } else {
            let (white, black) = (second, third);
            let over = (white + black).max(1.0);
            let (white, black) = (white / over, black / over);
            let pure = |sector: f64| {
                let turn = (sector + hue / 60.0).rem_euclid(6.0);
                let level = ((turn - 3.0).abs() - 1.0).clamp(0.0, 1.0);
                byte(level * (1.0 - white - black) + white)
            };
            Color::new_rgb(pure(0.0), pure(4.0), pure(2.0))
        }
    };
    Some(Color {
        alpha: byte(alpha),
        ..color
    })
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a share of 255"
)]
fn byte(share: f64) -> u8 {
    (share.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn part(text: &str) -> Option<(f64, &str)> {
    if text == "none" {
        return Some((0.0, ""));
    }
    let digits = |from: usize| {
        let bytes = text.as_bytes();
        (from..bytes.len())
            .find(|&at| !bytes[at].is_ascii_digit())
            .unwrap_or(bytes.len())
    };
    let signed = |at: usize| at + usize::from(text[at..].starts_with(['+', '-']));
    let mut end = digits(signed(0));
    if text[end..].starts_with('.') {
        end = digits(end + 1);
    }
    if text[end..].starts_with(['e', 'E']) {
        let exponent = signed(end + 1);
        if digits(exponent) > exponent {
            end = digits(exponent);
        }
    }
    let number = text[..end].parse::<f64>().ok()?;
    number.is_finite().then(|| (number, &text[end..]))
}

fn degrees(unit: &str) -> Option<f64> {
    Some(match unit {
        "" | "deg" => 1.0,
        "grad" => 0.9,
        "rad" => 180.0 / std::f64::consts::PI,
        "turn" => 360.0,
        _ => return None,
    })
}

fn pixels(unit: &str) -> Option<f64> {
    Some(match unit {
        "" | "px" => 1.0,
        "in" => 96.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        "q" | "Q" => 96.0 / 101.6,
        "pt" => 96.0 / 72.0,
        "pc" => 16.0,
        _ => return None,
    })
}

fn transform(value: &str) -> Option<String> {
    let value = value.trim();
    if value == "none" || Transform::from_str(value).is_ok() {
        return None;
    }
    let mut new = Vec::new();
    let mut at = 0;
    while at < value.len() {
        let open = at + value[at..].find('(')?;
        let close = until(value, open + 1..value.len(), b")");
        if close == value.len() {
            return None;
        }
        new.push(transform_function(
            value[at..open].trim(),
            &value[open + 1..close],
        )?);
        at = close + 1 + value[close + 1..].len() - value[close + 1..].trim_start().len();
    }
    Some(new.join(" "))
}

fn transform_function(name: &str, arguments: &str) -> Option<String> {
    let parts = arguments
        .split(|next: char| next.is_ascii_whitespace() || next == ',')
        .filter(|part| !part.is_empty())
        .map(part)
        .collect::<Option<Vec<_>>>()?;
    let length = |(value, unit): (f64, &str)| Some(value * pixels(unit)?);
    let angle = |(value, unit): (f64, &str)| Some(value * degrees(unit)?);
    let factor = |(value, unit): (f64, &str)| match unit {
        "" => Some(value),
        "%" => Some(value / 100.0),
        _ => None,
    };
    Some(match (name, parts.as_slice()) {
        ("matrix", [_, _, _, _, _, _]) => {
            let numbers = parts
                .into_iter()
                .map(|part| Some(factor(part)?.to_string()));
            format!("matrix({})", numbers.collect::<Option<Vec<_>>>()?.join(" "))
        }
        ("translate" | "translateX", [x]) => format!("translate({} 0)", length(*x)?),
        ("translateY", [y]) => format!("translate(0 {})", length(*y)?),
        ("translate", [x, y]) => format!("translate({} {})", length(*x)?, length(*y)?),
        ("translate3d", [x, y, (0.0, _)]) => {
            format!("translate({} {})", length(*x)?, length(*y)?)
        }
        ("translateZ", [(0.0, _)]) => "translate(0 0)".to_owned(),
        ("scale", [both]) => format!("scale({0} {0})", factor(*both)?),
        ("scale", [x, y]) => format!("scale({} {})", factor(*x)?, factor(*y)?),
        ("scaleX", [x]) => format!("scale({} 1)", factor(*x)?),
        ("scaleY", [y]) => format!("scale(1 {})", factor(*y)?),
        ("rotate" | "rotateZ", [turn]) => format!("rotate({})", angle(*turn)?),
        ("skew" | "skewX", [x]) => format!("skewX({})", angle(*x)?),
        ("skewY", [y]) => format!("skewY({})", angle(*y)?),
        ("skew", [x, y]) => {
            let tangent = |turn| Some(f64::tan(angle(turn)?.to_radians()));
            format!("matrix(1 {} {} 1 0 0)", tangent(*y)?, tangent(*x)?)
        }
        _ => return None,
    })
}
