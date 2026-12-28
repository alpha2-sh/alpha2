//! Bounds what drawing one page decodes and draws before hayro, which decodes every stream it
//! reads in full and interprets a form or glyph procedure every time it is invoked.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::rc::Rc;

use alpha2_model::MAX_SVG_DOCUMENT_BYTES;
use hayro_svg::hayro_syntax::Filter;
use hayro_svg::hayro_syntax::content::TypedIter;
use hayro_svg::hayro_syntax::content::ops::TypedInstruction;
use hayro_svg::hayro_syntax::object::{
    Array, Dict, MaybeRef, Name, Object, ObjectIdentifier, Stream,
};
use hayro_svg::hayro_syntax::page::Page;
use hayro_svg::hayro_syntax::xref::XRef;

use super::MAX_IMAGE_DATA_BYTES;
use super::content::{Color, Colors, Content, Cost, NOTHING, Recorder, TextMode};
use super::glyphs::{MAX_OUTLINE_STEPS, Outlines, too_many_steps};
use crate::api::ExtensionError;
use crate::budget::MAX_SOURCE_IMAGE_PIXELS;
use crate::svg::jpeg_size;

/// Most bytes the streams one page reaches may decode to together.
pub(super) const MAX_DECODED_BYTES: u64 = 256 * 1024 * 1024;

/// Most bytes the content streams one page reaches (contents, forms, patterns, glyph procedures,
/// appearances) may decode to together, as much as an SVG document may be.
const MAX_CONTENT_BYTES: u64 = MAX_SVG_DOCUMENT_BYTES as u64;

/// Most elements of markup one page may draw. A draw is about 137 bytes of SVG, so this is what
/// the markup limit would refuse after the conversion.
const MAX_DRAWS: u64 = MAX_SVG_DOCUMENT_BYTES as u64 / 128;

/// Deepest chain of forms, patterns, and glyph procedures counted; hayro stops at 50.
const MAX_INVOCATION_DEPTH: usize = 256;

/// Most objects, direct or not, the walk from one page visits.
const MAX_VISITS: usize = 1 << 21;

const MAX_READ_BYTES: u64 = 256 * 1024 * 1024;

const MAX_MARKUP_BYTES: u64 = 64 * 1024 * 1024;

const ELEMENT_BYTES: u64 = 128;

const MAX_NESTED_VALUES: usize = 64;

/// The fonts every PDF reader has, which hayro draws with its bundled substitutes.
const STANDARD_FONTS: [&str; 14] = [
    "Helvetica",
    "Helvetica-Bold",
    "Helvetica-Oblique",
    "Helvetica-BoldOblique",
    "Courier",
    "Courier-Bold",
    "Courier-Oblique",
    "Courier-BoldOblique",
    "Times-Roman",
    "Times-Bold",
    "Times-Italic",
    "Times-BoldItalic",
    "Symbol",
    "ZapfDingbats",
];

/// Keys of a stream's own dictionary that describe its bytes rather than lead elsewhere.
const STREAM_KEYS: [&[u8]; 4] = [b"Length", b"Filter", b"DecodeParms", b"DL"];

/// hayro-interpret takes an object for what the place that names it holds, whatever its own
/// `/Type` says.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Role {
    Data,
    Content,
    XObject,
    Mask,
    Font,
    State,
    SoftMask,
    Glyphs,
    Named(Kind),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    XObject,
    Pattern,
    PatternSetting,
    Font,
    State,
    Shading,
}

impl Kind {
    const fn role(self) -> Role {
        match self {
            Self::XObject => Role::XObject,
            Self::Pattern | Self::PatternSetting => Role::Content,
            Self::Font => Role::Font,
            Self::State => Role::State,
            Self::Shading => Role::Data,
        }
    }
}

const CATEGORIES: [(&[u8], Role); 6] = [
    (b"XObject", Role::Named(Kind::XObject)),
    (b"Pattern", Role::Named(Kind::Pattern)),
    (b"Font", Role::Named(Kind::Font)),
    (b"ExtGState", Role::Named(Kind::State)),
    (b"ColorSpace", Role::Data),
    (b"Shading", Role::Named(Kind::Shading)),
];

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Drawn {
    Page,
    Object(ObjectIdentifier),
    Glyph(usize),
    AnyGlyph,
    Outlines(usize),
    Value(usize),
}

type Named = HashMap<Vec<u8>, Vec<Drawn>>;

#[derive(Clone, Default)]
pub(super) struct Names {
    xobjects: Rc<Named>,
    patterns: Rc<Named>,
    pattern_settings: Rc<Named>,
    fonts: Rc<Named>,
    states: Rc<Named>,
    shadings: Rc<Named>,
}

impl Names {
    fn of(&self, kind: Kind) -> &Rc<Named> {
        match kind {
            Kind::XObject => &self.xobjects,
            Kind::Pattern => &self.patterns,
            Kind::PatternSetting => &self.pattern_settings,
            Kind::Font => &self.fonts,
            Kind::State => &self.states,
            Kind::Shading => &self.shadings,
        }
    }

    fn of_mut(&mut self, kind: Kind) -> &mut Rc<Named> {
        match kind {
            Kind::XObject => &mut self.xobjects,
            Kind::Pattern => &mut self.patterns,
            Kind::PatternSetting => &mut self.pattern_settings,
            Kind::Font => &mut self.fonts,
            Kind::State => &mut self.states,
            Kind::Shading => &mut self.shadings,
        }
    }
}

struct Walk<'a> {
    xref: &'a XRef,
    stack: Vec<(MaybeRef<Object<'a>>, Role)>,
    seen: HashSet<(ObjectIdentifier, Role)>,
    visits: usize,
    decoded: u64,
    /// Bytes the content streams decode to.
    content: u64,
    pixels: u64,
    substituted: Vec<String>,
    contents: HashMap<Drawn, Content>,
    images: HashMap<ObjectIdentifier, Cost>,
    sized: HashMap<ObjectIdentifier, Sized>,
    globals: HashMap<ObjectIdentifier, u64>,
    data_lengths: HashMap<ObjectIdentifier, u64>,
    values: Vec<MaybeRef<Object<'a>>>,
    longest_dash: u64,
    strokes_text: bool,
    text_modes: HashSet<TextMode>,
    outlines: RefCell<Outlines<'a>>,
    pixels_of_named_spaces: u64,
    most_device_n_components: u64,
    resources: HashMap<ObjectIdentifier, Names>,
    categories: HashMap<(ObjectIdentifier, Kind), Rc<Named>>,
    all: Names,
    /// hayro-interpret lets a form's extra `Q` restore states of the stream that invoked it.
    unbalanced: bool,
    glyphs: Vec<Vec<Drawn>>,
    fonts: HashMap<ObjectIdentifier, Option<Drawn>>,
    procedures: HashMap<ObjectIdentifier, Drawn>,
    states: HashMap<ObjectIdentifier, Vec<Drawn>>,
}

#[derive(Default)]
struct Costs<'w> {
    drawn: HashMap<Drawn, Option<Cost>>,
    shared: HashMap<(Kind, &'w [u8]), Cost>,
    values: HashMap<ObjectIdentifier, u64>,
    any_pattern: Option<Cost>,
}

/// Refuses a page whose streams decode past [`MAX_DECODED_BYTES`], whose content streams decode
/// past [`MAX_CONTENT_BYTES`], or whose images decode past [`MAX_SOURCE_IMAGE_PIXELS`], and one
/// that draws more than [`MAX_DRAWS`] elements, image pixels, [`MAX_IMAGE_DATA_BYTES`] of image
/// data, [`MAX_MARKUP_BYTES`] of paths and dashes, or [`MAX_READ_BYTES`] of decoded streams with
/// every invocation of its forms, patterns, and glyph procedures counted, before hayro reads it.
/// Answers the simple fonts it uses that are neither embedded nor one of the standard 14, which
/// hayro substitutes.
///
/// # Errors
/// [`ExtensionError::Budget`].
pub(super) fn check_page(page: &Page<'_>) -> Result<Vec<String>, ExtensionError> {
    let mut walk = Walk::new(page.xref());
    walk.page_contents(page)?;
    let appearances = walk.appearances(page)?;
    walk.objects()?;
    walk.named_color_spaces()?;
    walk.check_drawing(&appearances)?;
    Ok(walk.substituted)
}

pub(super) fn is_named(dict: &Dict<'_>, key: &[u8], name: &[u8]) -> bool {
    dict.get::<Name<'_>>(key)
        .is_some_and(|value| value.as_ref() == name)
}

/// The stream hayro-interpret's `appearance_stream` picks.
fn appearance(annotation: &Dict<'_>) -> Option<ObjectIdentifier> {
    // PDF 32000-1:2008 12.5.3.
    const HIDDEN: u32 = 1 << 1;
    const NO_VIEW: u32 = 1 << 5;
    if annotation.get::<u32>(b"F").unwrap_or(0) & (HIDDEN | NO_VIEW) != 0 {
        return None;
    }
    let appearances = annotation.get::<Dict<'_>>(b"AP")?;
    let id = match appearances.get::<Object<'_>>(b"N")? {
        Object::Stream(_) => appearances.get_ref(b"N")?,
        Object::Dict(states) => {
            let state = |name: &[u8]| {
                states.get::<Stream<'_>>(name)?;
                states.get_ref(name)
            };
            annotation
                .get::<Name<'_>>(b"AS")
                .and_then(|name| state(name.as_ref()))
                .or_else(|| state(b"Off"))?
        }
        _ => return None,
    };
    Some(id.into())
}

impl<'a> Walk<'a> {
    fn new(xref: &'a XRef) -> Self {
        Self {
            xref,
            stack: Vec::new(),
            seen: HashSet::new(),
            visits: 0,
            decoded: 0,
            content: 0,
            pixels: 0,
            substituted: Vec::new(),
            contents: HashMap::new(),
            images: HashMap::new(),
            sized: HashMap::new(),
            globals: HashMap::new(),
            data_lengths: HashMap::new(),
            values: Vec::new(),
            longest_dash: 0,
            strokes_text: false,
            text_modes: HashSet::from([TextMode::default()]),
            outlines: RefCell::new(Outlines::new()),
            pixels_of_named_spaces: 0,
            most_device_n_components: 0,
            resources: HashMap::new(),
            categories: HashMap::new(),
            all: Names::default(),
            unbalanced: false,
            glyphs: Vec::new(),
            fonts: HashMap::new(),
            procedures: HashMap::new(),
            states: HashMap::new(),
        }
    }

    fn visit(&mut self) -> Result<(), ExtensionError> {
        self.visits += 1;
        if self.visits > MAX_VISITS {
            return Err(ExtensionError::Budget(format!(
                "the page reaches more than {MAX_VISITS} objects"
            )));
        }
        Ok(())
    }

    fn page_contents(&mut self, page: &Page<'a>) -> Result<(), ExtensionError> {
        const KEY: &[u8] = b"Contents";
        let mut listed = Vec::new();
        if page.raw().get::<Stream<'_>>(KEY).is_some() {
            listed.extend(page.raw().get_ref(KEY));
        } else if let Some(array) = page.raw().get::<Array<'_>>(KEY) {
            for item in array.raw_iter() {
                self.visit()?;
                listed.extend(item.as_obj_ref());
            }
        }
        let mut lengths = HashMap::<ObjectIdentifier, u64>::new();
        for id in listed.into_iter().map(ObjectIdentifier::from) {
            let length = match lengths.get(&id) {
                Some(length) => {
                    self.add_content(*length)?;
                    *length
                }
                None => match self.xref.get::<Stream<'_>>(id) {
                    Some(stream) => self.measure(&stream, true, false)?.1,
                    None => 0,
                },
            };
            lengths.insert(id, length);
        }
        let mut content = self.record(page.typed_operations(), true)?;
        content.own.read = self.content;
        let resources = page.resources();
        content.names = Some(self.enter(|category| {
            let dict = match category {
                b"XObject" => &resources.x_objects,
                b"Pattern" => &resources.patterns,
                b"Font" => &resources.fonts,
                b"ExtGState" => &resources.ext_g_states,
                b"ColorSpace" => &resources.color_spaces,
                b"Shading" => &resources.shadings,
                _ => return None,
            };
            Some(MaybeRef::NotRef(Object::Dict(dict.clone())))
        }));
        self.contents.insert(Drawn::Page, content);
        Ok(())
    }

    fn appearances(
        &mut self,
        page: &Page<'a>,
    ) -> Result<HashMap<ObjectIdentifier, u64>, ExtensionError> {
        let mut drawn = HashMap::<ObjectIdentifier, u64>::new();
        let Some(annotations) = page.raw().get::<Array<'_>>(b"Annots") else {
            return Ok(drawn);
        };
        let mut read = HashMap::<ObjectIdentifier, Option<ObjectIdentifier>>::new();
        for item in annotations.raw_iter() {
            self.visit()?;
            let id = match item {
                MaybeRef::Ref(reference) => {
                    let id = ObjectIdentifier::from(reference);
                    let xref = self.xref;
                    *read.entry(id).or_insert_with(|| {
                        xref.get::<Dict<'_>>(id)
                            .and_then(|annotation| appearance(&annotation))
                    })
                }
                MaybeRef::NotRef(Object::Dict(annotation)) => appearance(&annotation),
                MaybeRef::NotRef(_) => None,
            };
            if let Some(id) = id {
                *drawn.entry(id).or_default() += 1;
                self.push(id, Role::Content);
            }
        }
        Ok(drawn)
    }

    fn push(&mut self, id: ObjectIdentifier, role: Role) {
        self.stack.push((MaybeRef::Ref(id.into()), role));
    }

    fn lead(&mut self, dict: &Dict<'a>, key: &[u8], role: Role) {
        if let Some(value) = dict.get_raw::<Object<'_>>(key) {
            self.stack.push((value, role));
        }
    }

    fn named_color_spaces(&mut self) -> Result<(), ExtensionError> {
        let beyond = self
            .most_device_n_components
            .saturating_sub(MAX_CAPPED_COMPONENTS);
        self.add_decoded(self.pixels_of_named_spaces.saturating_mul(beyond))
    }

    fn objects(&mut self) -> Result<(), ExtensionError> {
        while let Some((value, role)) = self.stack.pop() {
            self.visit()?;
            let (object, id) = match value {
                MaybeRef::Ref(reference) => {
                    let id = ObjectIdentifier::from(reference);
                    if !self.seen.insert((id, role)) {
                        continue;
                    }
                    match self.xref.get::<Object<'_>>(id) {
                        Some(object) => (object, Some(id)),
                        None => continue,
                    }
                }
                MaybeRef::NotRef(object) => (object, None),
            };
            self.object(object, role, id)?;
        }
        Ok(())
    }

    fn object(
        &mut self,
        object: Object<'a>,
        role: Role,
        id: Option<ObjectIdentifier>,
    ) -> Result<(), ExtensionError> {
        match (role, object) {
            (Role::Named(kind), Object::Dict(dict)) => {
                self.stack
                    .extend(dict.entries().map(|(_, value)| (value, kind.role())));
            }
            (Role::Glyphs, Object::Dict(dict)) => {
                self.stack
                    .extend(dict.entries().map(|(_, value)| (value, Role::Content)));
            }
            (Role::Font, Object::Dict(dict)) => {
                self.font(&dict);
                self.resources_of(&dict);
                for (key, value) in dict.entries() {
                    match key.as_ref() {
                        b"CharProcs" => self.stack.push((value, Role::Glyphs)),
                        b"Resources" => {}
                        _ => self.stack.push((value, Role::Data)),
                    }
                }
            }
            (Role::State, Object::Dict(dict)) => {
                self.lead(&dict, b"SMask", Role::SoftMask);
                self.lead(&dict, b"TR", Role::Data);
                self.lead(&dict, b"TR2", Role::Data);
                let font = dict
                    .get::<Array<'_>>(b"Font")
                    .and_then(|font| font.raw_iter().next());
                self.stack.extend(font.map(|font| (font, Role::Font)));
            }
            (Role::SoftMask, Object::Dict(dict)) => {
                self.lead(&dict, b"G", Role::Content);
                self.lead(&dict, b"TR", Role::Data);
            }
            (Role::XObject, Object::Stream(stream))
                if is_named(stream.dict(), b"Subtype", b"Image") =>
            {
                self.drawn_image(&stream, id)?;
            }
            (Role::Mask, Object::Stream(stream)) => {
                let mask = self.sized(&stream)?;
                self.hold(mask, mask.held_per_pixel(Some(1), 1))?;
            }
            (Role::XObject | Role::Content, Object::Stream(stream)) => {
                self.drawn_content(&stream, role, id)?;
            }
            (Role::Content, Object::Dict(dict)) => self.lead(&dict, b"Shading", Role::Data),
            (Role::Data, Object::Dict(dict)) => {
                self.stack
                    .extend(dict.entries().map(|(_, value)| (value, Role::Data)));
            }
            (Role::Data, Object::Array(array)) => {
                if is_device_n(&array) {
                    let read = components(Object::Array(array.clone()), 0);
                    self.most_device_n_components =
                        self.most_device_n_components.max(read.unwrap_or(0));
                }
                self.stack
                    .extend(array.raw_iter().map(|item| (item, Role::Data)));
            }
            (Role::Data, Object::Stream(stream)) => {
                let (_, length) = self.measure(&stream, false, false)?;
                if let Some(id) = id {
                    self.data_lengths.insert(id, length);
                }
                let values = stream.dict().entries();
                self.stack.extend(
                    values
                        .filter(|(key, _)| !STREAM_KEYS.contains(&key.as_ref()))
                        .map(|(_, value)| (value, Role::Data)),
                );
            }
            _ => {}
        }
        Ok(())
    }

    fn drawn_image(
        &mut self,
        stream: &Stream<'a>,
        id: Option<ObjectIdentifier>,
    ) -> Result<(), ExtensionError> {
        let draw = self.image(stream)?;
        if let Some(id) = id {
            self.images.insert(id, draw);
        }
        let dict = stream.dict();
        self.lead(dict, b"ColorSpace", Role::Data);
        if let Some(mask) = mask_key(dict) {
            self.lead(dict, mask, Role::Mask);
        }
        Ok(())
    }

    fn drawn_content(
        &mut self,
        stream: &Stream<'a>,
        role: Role,
        id: Option<ObjectIdentifier>,
    ) -> Result<(), ExtensionError> {
        let is_form = role == Role::XObject;
        let Some(key) = id.map(Drawn::Object) else {
            return Ok(());
        };
        if let Some(known) = self.contents.get_mut(&key) {
            known.is_form |= is_form;
            return Ok(());
        }
        let (bytes, _) = self.measure(stream, true, true)?;
        let mut content = self.record(TypedIter::new(&bytes), false)?;
        content.is_form = is_form;
        content.own.read = (bytes.len() as u64).saturating_add(parsed(stream.dict()));
        content.names = self.resources_of(stream.dict());
        self.lead(stream.dict(), b"Group", Role::Data);
        self.contents.insert(key, content);
        Ok(())
    }

    /// Records a simple font that is neither embedded nor standard. Composite fonts are
    /// recorded when hayro asks for their fallback.
    fn font(&mut self, dict: &Dict<'_>) {
        let simple = [b"Type1".as_slice(), b"MMType1", b"TrueType"]
            .iter()
            .any(|subtype| is_named(dict, b"Subtype", subtype));
        if !simple {
            return;
        }
        let embedded = dict
            .get::<Dict<'_>>(b"FontDescriptor")
            .is_some_and(|descriptor| {
                [b"FontFile".as_slice(), b"FontFile2", b"FontFile3"]
                    .iter()
                    .any(|key| descriptor.contains_key(key))
            });
        let Some(name) = dict.get::<Name<'_>>(b"BaseFont") else {
            return;
        };
        // A subset tag is six capitals and a plus sign.
        let name = name.as_str();
        let name = match name.split_once('+') {
            Some((tag, rest)) if tag.len() == 6 && tag.bytes().all(|b| b.is_ascii_uppercase()) => {
                rest
            }
            _ => name,
        };
        if !embedded
            && !STANDARD_FONTS.contains(&name)
            && !self.substituted.iter().any(|seen| seen == name)
        {
            self.substituted.push(name.to_owned());
        }
    }

    fn resources_of(&mut self, dict: &Dict<'a>) -> Option<Names> {
        let id = dict.get_ref(b"Resources").map(ObjectIdentifier::from);
        if let Some(known) = id.and_then(|id| self.resources.get(&id)) {
            return Some(known.clone());
        }
        let resources = dict.get::<Dict<'_>>(b"Resources")?;
        let names = self.enter(|category| resources.get_raw::<Object<'_>>(category));
        if let Some(id) = id {
            self.resources.insert(id, names.clone());
        }
        Some(names)
    }

    fn enter(&mut self, category: impl Fn(&[u8]) -> Option<MaybeRef<Object<'a>>>) -> Names {
        let mut names = Names::default();
        for (key, role) in CATEGORIES {
            let Some(value) = category(key) else { continue };
            if let Role::Named(kind) = role {
                *names.of_mut(kind) = self.named(kind, &value);
                if kind == Kind::Pattern {
                    names.pattern_settings = self.named(Kind::PatternSetting, &value);
                }
            }
            self.stack.push((value, role));
        }
        names
    }

    fn named(&mut self, kind: Kind, category: &MaybeRef<Object<'a>>) -> Rc<Named> {
        let id = category.as_obj_ref().map(ObjectIdentifier::from);
        if let Some(known) = id.and_then(|id| self.categories.get(&(id, kind))) {
            return Rc::clone(known);
        }
        let mut named = Named::new();
        if let Some(dict) = self.dict_of(category) {
            for (name, value) in dict.entries() {
                let leads = match kind {
                    Kind::XObject | Kind::Pattern => object_of(&value).into_iter().collect(),
                    Kind::Font => self.glyphs_of(&value).into_iter().collect(),
                    Kind::State => self.state_of(&value),
                    Kind::PatternSetting | Kind::Shading => vec![self.value(value)],
                };
                named.insert(name.as_ref().to_vec(), leads);
            }
        }
        let all = Rc::make_mut(self.all.of_mut(kind));
        for (name, leads) in &named {
            all.entry(name.clone()).or_default().extend(leads);
        }
        let named = Rc::new(named);
        if let Some(id) = id {
            self.categories.insert((id, kind), Rc::clone(&named));
        }
        named
    }

    fn value(&mut self, value: MaybeRef<Object<'a>>) -> Drawn {
        self.values.push(value);
        Drawn::Value(self.values.len() - 1)
    }

    fn dict_of(&self, value: &MaybeRef<Object<'a>>) -> Option<Dict<'a>> {
        match value {
            MaybeRef::Ref(reference) => self.xref.get::<Dict<'a>>((*reference).into()),
            MaybeRef::NotRef(Object::Dict(dict)) => Some(dict.clone()),
            MaybeRef::NotRef(_) => None,
        }
    }

    fn glyphs_of(&mut self, font: &MaybeRef<Object<'a>>) -> Option<Drawn> {
        let id = font.as_obj_ref().map(ObjectIdentifier::from);
        if let Some(known) = id.and_then(|id| self.fonts.get(&id)) {
            return *known;
        }
        let glyphs = match self.dict_of(font) {
            Some(font) if is_named(&font, b"Subtype", b"Type3") => font
                .get_raw::<Object<'_>>(b"CharProcs")
                .map(|procedures| self.procedures_of(&procedures)),
            Some(font) => Some(Drawn::Outlines(self.outlines.get_mut().add(font))),
            None => None,
        };
        if let Some(id) = id {
            self.fonts.insert(id, glyphs);
        }
        glyphs
    }

    fn procedures_of(&mut self, procedures: &MaybeRef<Object<'a>>) -> Drawn {
        let id = procedures.as_obj_ref().map(ObjectIdentifier::from);
        if let Some(known) = id.and_then(|id| self.procedures.get(&id)) {
            return *known;
        }
        let glyphs = Drawn::Glyph(self.glyphs.len());
        self.glyphs.push(
            self.dict_of(procedures)
                .iter()
                .flat_map(Dict::entries)
                .filter_map(|(_, value)| object_of(&value))
                .collect(),
        );
        if let Some(id) = id {
            self.procedures.insert(id, glyphs);
        }
        glyphs
    }

    fn state_of(&mut self, state: &MaybeRef<Object<'a>>) -> Vec<Drawn> {
        let id = state.as_obj_ref().map(ObjectIdentifier::from);
        if let Some(known) = id.and_then(|id| self.states.get(&id)) {
            return known.clone();
        }
        let mut leads = vec![self.value(match state {
            MaybeRef::Ref(reference) => MaybeRef::Ref(*reference),
            MaybeRef::NotRef(object) => MaybeRef::NotRef(object.clone()),
        })];
        if let Some(state) = self.dict_of(state) {
            let dash = state
                .get::<Array<'_>>(b"D")
                .and_then(|dash| dash.iter::<Object<'_>>().next())
                .and_then(Object::into_array);
            self.dash(dash.as_ref());
            let group = state
                .get::<Dict<'_>>(b"SMask")
                .and_then(|mask| mask.get_ref(b"G"));
            leads.extend(group.map(|group| Drawn::Object(group.into())));
            let font = state
                .get::<Array<'_>>(b"Font")
                .and_then(|font| font.raw_iter().next());
            leads.extend(font.and_then(|font| self.glyphs_of(&font)));
        }
        if let Some(id) = id {
            self.states.insert(id, leads.clone());
        }
        leads
    }

    fn measure(
        &mut self,
        stream: &Stream<'_>,
        content: bool,
        keep: bool,
    ) -> Result<(Vec<u8>, u64), ExtensionError> {
        let decoded_left = MAX_DECODED_BYTES - self.decoded;
        let content_left = MAX_CONTENT_BYTES - self.content;
        let left = if content {
            decoded_left.min(content_left)
        } else {
            decoded_left
        };
        let decoded = decode(stream, left, keep).map_err(|error| match error {
            ExtensionError::Budget(_) if content && content_left < decoded_left => {
                too_much_content()
            }
            error => error,
        })?;
        let (bytes, length) = match decoded {
            Decoded::Bytes(bytes) => {
                let length = bytes.len() as u64;
                (bytes, length)
            }
            Decoded::Length(length) => (Vec::new(), length),
            // hayro reads no content or data through an image codec.
            Decoded::Image {
                coded, pre_codec, ..
            } => {
                if pre_codec {
                    self.add_decoded(coded.len() as u64)?;
                }
                return Ok((Vec::new(), 0));
            }
        };
        if content {
            self.add_content(length)?;
        } else {
            self.add_decoded(length)?;
        }
        Ok((bytes, length))
    }

    fn image(&mut self, stream: &Stream<'_>) -> Result<Cost, ExtensionError> {
        let dict = stream.dict();
        let sized = self.sized(stream)?;
        let flag = |short: &[u8], long: &[u8]| {
            dict.get::<bool>(short)
                .or_else(|| dict.get::<bool>(long))
                .unwrap_or(false)
        };
        let stencil = flag(b"IM", b"ImageMask");
        let masked = dict.contains_key(b"SMask")
            || dict.contains_key(b"Mask")
            || dict
                .get::<i32>(b"SMaskInData")
                .is_some_and(|value| value != 0);
        let space = dict
            .get::<Object<'_>>(b"CS")
            .or_else(|| dict.get::<Object<'_>>(b"ColorSpace"));
        let components = match space {
            _ if stencil => Some(1),
            Some(space) => components(space, 0),
            None => Some(sized.codec_components.max(1)),
        };
        if components.is_none() {
            self.pixels_of_named_spaces = self.pixels_of_named_spaces.saturating_add(sized.pixels);
        }
        // hayro-svg writes an RGB PNG, with alpha when the image is masked, and a mask of another
        // size as a gray image of its own.
        let output = if masked || stencil { 4 } else { 3 };
        self.hold(sized, sized.held_per_pixel(components, output))?;
        let mut draw = sized.drawn(if masked { 4 } else { 3 });
        if let Some(mask) = mask_key(dict).and_then(|key| dict.get::<Stream<'_>>(key)) {
            let once = self.sized(&mask)?.drawn(1);
            // hayro-interpret decodes a mask with a matte once for the matte and once for itself.
            let times = if mask.dict().contains_key(b"Matte") {
                2
            } else {
                1
            };
            draw = draw.add(Cost {
                draws: 0,
                ..once.times(times)
            });
        }
        if stencil {
            draw.places = 1;
            draw.places_in_callers_fill = 1;
        }
        draw.read = draw.read.saturating_add(parsed(dict));
        Ok(draw)
    }

    fn hold(&mut self, image: Sized, per_pixel: u64) -> Result<(), ExtensionError> {
        self.pixels = self.pixels.saturating_add(image.decoded_pixels);
        if self.pixels > MAX_SOURCE_IMAGE_PIXELS {
            return Err(too_many_pixels());
        }
        self.add_decoded(
            image
                .pixels
                .saturating_mul(per_pixel)
                .saturating_add(image.other_codec_bytes),
        )
    }

    /// Decodes an image's filters up to its codec, counting what they decode, and sizes it from
    /// the bytes its codec reads; once per object.
    fn sized(&mut self, stream: &Stream<'_>) -> Result<Sized, ExtensionError> {
        let dict = stream.dict();
        let id = dict.obj_id();
        if let Some(sized) = id.and_then(|id| self.sized.get(&id)) {
            return Ok(*sized);
        }
        let (width, height) = declared_size(dict);
        if u64::from(width) * u64::from(height) > MAX_SOURCE_IMAGE_PIXELS {
            return Err(too_many_pixels());
        }
        let mut read = 0;
        let mut sized = match decode(stream, MAX_DECODED_BYTES - self.decoded, false)? {
            Decoded::Image {
                codec,
                coded,
                params,
                pre_codec,
            } => {
                read += coded.len() as u64;
                if pre_codec {
                    self.add_decoded(coded.len() as u64)?;
                }
                if codec == Filter::Jbig2Decode
                    && let Some(globals) = params.get::<Stream<'_>>(b"JBIG2Globals")
                {
                    read += self.jbig2_globals(&globals)?;
                }
                image_size(dict, Some((codec, &coded, &params)))?
            }
            Decoded::Length(length) => {
                read += length;
                self.add_decoded(length)?;
                image_size(dict, None)?
            }
            Decoded::Bytes(bytes) => {
                read += bytes.len() as u64;
                self.add_decoded(bytes.len() as u64)?;
                image_size(dict, None)?
            }
        };
        sized.read = read;
        if let Some(id) = id {
            self.sized.insert(id, sized);
        }
        Ok(sized)
    }

    /// hayro-syntax decodes the globals again for every image that names them.
    fn jbig2_globals(&mut self, globals: &Stream<'_>) -> Result<u64, ExtensionError> {
        let id = globals.dict().obj_id();
        if let Some(length) = id.and_then(|id| self.globals.get(&id)).copied() {
            self.add_decoded(length)?;
            return Ok(length);
        }
        let (_, length) = self.measure(globals, false, false)?;
        if let Some(id) = id {
            self.globals.insert(id, length);
        }
        Ok(length)
    }

    fn dash(&mut self, dash: Option<&Array<'_>>) {
        let length = dash.map_or(0, |dash| dash.data().len() as u64);
        self.longest_dash = self.longest_dash.max(length);
    }

    /// What a content stream draws, counting the inline images it holds.
    fn record(
        &mut self,
        mut operations: TypedIter<'_>,
        is_page: bool,
    ) -> Result<Content, ExtensionError> {
        let mut recorder = Recorder::new(is_page);
        while let Some(operation) = operations.next() {
            match operation {
                TypedInstruction::InlineImage(inline) => {
                    let draw = self.image(inline.0)?;
                    recorder.inline_image(draw);
                }
                TypedInstruction::DashPattern(dash) => self.dash(Some(dash.0)),
                operation => recorder.follow(&operation),
            }
        }
        self.unbalanced |= recorder.lost_a_state;
        self.strokes_text |= recorder.strokes_text;
        self.text_modes.extend(&recorder.text_modes);
        Ok(recorder.finish(is_page))
    }

    fn add_content(&mut self, bytes: u64) -> Result<(), ExtensionError> {
        self.content = self.content.saturating_add(bytes);
        if self.content > MAX_CONTENT_BYTES {
            return Err(too_much_content());
        }
        self.add_decoded(bytes)
    }

    fn add_decoded(&mut self, bytes: u64) -> Result<(), ExtensionError> {
        self.decoded = self.decoded.saturating_add(bytes);
        if self.decoded > MAX_DECODED_BYTES {
            return Err(too_much_decoded());
        }
        Ok(())
    }

    fn check_drawing(
        &mut self,
        appearances: &HashMap<ObjectIdentifier, u64>,
    ) -> Result<(), ExtensionError> {
        self.unbalanced |= self
            .contents
            .values()
            .any(|content| content.is_form && content.restores_more_than_it_saves)
            || !appearances.is_empty() && self.contents[&Drawn::Page].leaves_a_changed_state
            || appearances.keys().any(|id| {
                self.contents
                    .get(&Drawn::Object(*id))
                    .is_some_and(|content| content.restores_more_than_it_saves)
            });
        let costs = &mut Costs::default();
        let mut total = self.cost(Drawn::Page, 0, costs)?;
        for (id, times) in appearances {
            let each = self.cost_of(Kind::Pattern, Drawn::Object(*id), 0, costs)?;
            total = total.add(each.times(*times));
        }
        if self.unbalanced {
            let any = self.any_pattern(0, costs)?;
            total = total.add(any.times(total.places));
        }
        if total.draws > MAX_DRAWS {
            return Err(ExtensionError::Budget(format!(
                "the page draws more than {MAX_DRAWS} paths, glyphs, images, and form \
                 invocations, each form, pattern, and glyph procedure counted every time it is \
                 drawn"
            )));
        }
        if total.pixels > MAX_SOURCE_IMAGE_PIXELS {
            return Err(ExtensionError::Budget(format!(
                "the page's image draws decode more than {MAX_SOURCE_IMAGE_PIXELS} pixels"
            )));
        }
        if total.image_data > MAX_IMAGE_DATA_BYTES as u64 {
            return Err(ExtensionError::Budget(format!(
                "the page's image draws write more than {MAX_IMAGE_DATA_BYTES} bytes of image data"
            )));
        }
        if total.outline_steps > MAX_OUTLINE_STEPS {
            return Err(too_many_steps());
        }
        if self.markup(total) > MAX_MARKUP_BYTES {
            return Err(ExtensionError::Budget(format!(
                "drawing the page writes more than {MAX_MARKUP_BYTES} bytes of paths, stroked glyphs, \
                 and dashes, each form, pattern, and glyph procedure counted every time it is drawn"
            )));
        }
        if total.read > MAX_READ_BYTES {
            return Err(ExtensionError::Budget(format!(
                "drawing the page decodes more than {MAX_READ_BYTES} bytes, each form, pattern, \
                 glyph procedure, and image counted every time it is drawn"
            )));
        }
        Ok(())
    }

    fn markup(&self, total: Cost) -> u64 {
        // hayro-interpret writes a dash of 0 as 0.01.
        let dash = (4 * self.longest_dash).saturating_sub(ELEMENT_BYTES);
        let stroked_glyphs = if self.strokes_text {
            total.glyphs_not_only_filled
        } else {
            0
        };
        let dashes = total
            .strokes
            .saturating_add(stroked_glyphs)
            .saturating_mul(dash);
        total
            .draws
            .saturating_mul(ELEMENT_BYTES)
            .saturating_add(total.path_text)
            .saturating_add(dashes)
            .saturating_add(total.outline_text)
    }

    fn any_pattern<'w>(
        &'w self,
        depth: usize,
        costs: &mut Costs<'w>,
    ) -> Result<Cost, ExtensionError> {
        if let Some(known) = costs.any_pattern {
            return Ok(known);
        }
        let mut most = Cost::default();
        for name in self.all.patterns.keys() {
            most = most.max(self.name_cost(None, Kind::Pattern, name, depth, costs)?);
        }
        let most = most.with_colors_of_its_own();
        costs.any_pattern = Some(most);
        Ok(most)
    }

    /// The bytes hayro-interpret decodes and parses each time it builds a shading, a pattern, or
    /// a graphics state.
    fn value_cost(
        &self,
        value: &MaybeRef<Object<'a>>,
        depth: usize,
        costs: &mut Costs<'_>,
    ) -> Result<u64, ExtensionError> {
        const KEYS: [&[u8]; 6] = [
            b"Shading",
            b"Function",
            b"Functions",
            b"TR",
            b"TR2",
            b"SMask",
        ];
        if depth > MAX_NESTED_VALUES {
            return Err(ExtensionError::Budget(format!(
                "the page nests functions more than {MAX_NESTED_VALUES} deep"
            )));
        }
        let id = value.as_obj_ref().map(ObjectIdentifier::from);
        if let Some(known) = id.and_then(|id| costs.values.get(&id)) {
            return Ok(*known);
        }
        let object = match value {
            MaybeRef::Ref(reference) => self.xref.get::<Object<'a>>((*reference).into()),
            MaybeRef::NotRef(object) => Some(object.clone()),
        };
        let (dict, decoded) = match object {
            Some(Object::Array(items)) => {
                let mut total = items.data().len() as u64;
                for item in items.raw_iter() {
                    if !matches!(item, MaybeRef::NotRef(Object::Number(_) | Object::Name(_))) {
                        total = total.saturating_add(self.value_cost(&item, depth + 1, costs)?);
                    }
                }
                (None, total)
            }
            Some(Object::Dict(dict)) => (Some(dict), 0),
            Some(Object::Stream(stream)) => {
                let decoded = id.and_then(|id| self.data_lengths.get(&id));
                (Some(stream.dict().clone()), decoded.copied().unwrap_or(0))
            }
            _ => (None, 0),
        };
        let mut total = decoded;
        if let Some(dict) = dict {
            total = total.saturating_add(parsed(&dict));
            for key in KEYS {
                if let Some(value) = dict.get_raw::<Object<'_>>(key) {
                    total = total.saturating_add(self.value_cost(&value, depth + 1, costs)?);
                }
            }
        }
        if let Some(id) = id {
            costs.values.insert(id, total);
        }
        Ok(total)
    }

    fn colored<'w>(
        &'w self,
        content: &'w Content,
        drawn: Cost,
        colors: Colors,
        depth: usize,
        costs: &mut Costs<'w>,
    ) -> Result<Cost, ExtensionError> {
        let mut total = Cost {
            places_in_callers_fill: 0,
            places_in_callers_stroke: 0,
            ..drawn
        };
        for (color, fill, stroke) in [
            (colors.fill, drawn.places_in_callers_fill, 0),
            (colors.stroke, 0, drawn.places_in_callers_stroke),
        ] {
            total = total.add(match color {
                Color::Callers => Cost {
                    places_in_callers_fill: fill,
                    places_in_callers_stroke: stroke,
                    ..NOTHING
                },
                Color::Pattern(name) if fill + stroke > 0 => {
                    self.tile(content, name, depth, costs)?.times(fill + stroke)
                }
                Color::Plain | Color::Pattern(_) => NOTHING,
            });
        }
        Ok(total)
    }

    fn tile<'w>(
        &'w self,
        content: &'w Content,
        name: usize,
        depth: usize,
        costs: &mut Costs<'w>,
    ) -> Result<Cost, ExtensionError> {
        let names = content.names.as_ref();
        let tile = self.name_cost(names, Kind::Pattern, &content.words[name], depth, costs)?;
        Ok(tile.with_colors_of_its_own())
    }

    fn cost<'w>(
        &'w self,
        drawn: Drawn,
        depth: usize,
        costs: &mut Costs<'w>,
    ) -> Result<Cost, ExtensionError> {
        match costs.drawn.get(&drawn) {
            Some(Some(known)) => return Ok(*known),
            Some(None) => {
                return Err(ExtensionError::Budget(
                    "a form, pattern, or glyph procedure of the page draws itself".into(),
                ));
            }
            None => {}
        }
        if depth > MAX_INVOCATION_DEPTH {
            return Err(ExtensionError::Budget(format!(
                "the page nests forms, patterns, and glyph procedures more than \
                 {MAX_INVOCATION_DEPTH} deep"
            )));
        }
        costs.drawn.insert(drawn, None);
        let mut total = Cost::default();
        match drawn {
            Drawn::Glyph(font) => {
                for procedure in &self.glyphs[font] {
                    total = total.max(self.cost_of(Kind::Font, *procedure, depth, costs)?);
                }
            }
            Drawn::AnyGlyph => {
                for font in 0..self.glyphs.len() {
                    total = total.max(self.cost(Drawn::Glyph(font), depth + 1, costs)?);
                }
            }
            Drawn::Outlines(_) => {}
            Drawn::Value(value) => {
                total.read = self.value_cost(&self.values[value], 0, costs)?;
            }
            Drawn::Page | Drawn::Object(_) => {
                if let Some(content) = self.contents.get(&drawn) {
                    total = self.content_cost(content, depth, costs)?;
                }
            }
        }
        costs.drawn.insert(drawn, Some(total));
        Ok(total)
    }

    fn content_cost<'w>(
        &'w self,
        content: &'w Content,
        depth: usize,
        costs: &mut Costs<'w>,
    ) -> Result<Cost, ExtensionError> {
        let names = content.names.as_ref();
        let word = |place: usize| content.words[place].as_slice();
        let mut total = content.own;
        for ((name, colors), times) in &content.invoked {
            let each = self.name_cost(names, Kind::XObject, word(*name), depth, costs)?;
            let each = self.colored(content, each, *colors, depth, costs)?;
            total = total.add(each.times(*times));
        }
        for (name, places) in &content.places_in_patterns {
            let tile = self.tile(content, *name, depth, costs)?;
            total = total.add(tile.times(*places));
        }
        for (kind, used) in [
            (Kind::PatternSetting, &content.pattern_settings),
            (Kind::Shading, &content.shadings),
        ] {
            for (name, times) in used {
                let each = self.name_cost(names, kind, word(*name), depth, costs)?;
                total = total.add(each.times(*times));
            }
        }
        // A glyph of outlines is one path; a Type 3 glyph draws its costliest procedure.
        let mut state_glyph = ONE_GLYPH;
        let mut state_fonts = Vec::new();
        for (name, times) in &content.states {
            let each = self.name_cost(names, Kind::State, word(*name), depth, costs)?;
            total = total.add(each.with_colors_of_its_own().times(*times));
            for lead in self.leads(names, Kind::State, word(*name)) {
                match lead {
                    Drawn::Glyph(_) => {
                        state_glyph = state_glyph.max(self.cost(*lead, depth + 1, costs)?);
                    }
                    Drawn::Outlines(font) => state_fonts.push(*font),
                    _ => {}
                }
            }
        }
        for ((font, colors), bytes) in &content.shown {
            let mut glyph = match font {
                Some(font) => self.name_cost(names, Kind::Font, word(*font), depth, costs)?,
                None => Cost::default(),
            };
            if self.unbalanced || font.is_none() && content.is_form {
                glyph = glyph.max(self.cost(Drawn::AnyGlyph, depth + 1, costs)?);
            }
            let mut glyph = glyph.max(state_glyph);
            // hayro-interpret draws all of a `d1` glyph in the color of the text.
            glyph.places_in_callers_fill = glyph.places;
            glyph.places_in_callers_stroke = glyph.places;
            let glyph = self.colored(content, glyph, *colors, depth, costs)?;
            total = total.add(glyph.times(*bytes));
        }
        self.outlines_cost(content, &state_fonts)
            .map(|outlines| total.add(outlines))
    }

    fn outlines_cost(
        &self,
        content: &Content,
        state_fonts: &[usize],
    ) -> Result<Cost, ExtensionError> {
        let mut outlines = self.outlines.borrow_mut();
        let any_mode: Vec<TextMode> = self.text_modes.iter().copied().collect();
        let mut total = NOTHING;
        for ((font, mode), text) in &content.texts {
            let mut fonts = state_fonts.to_vec();
            if self.unbalanced || font.is_none() && content.is_form {
                fonts.extend(outlines.fonts());
            } else if let Some(font) = font {
                let named = self.leads(content.names.as_ref(), Kind::Font, &content.words[*font]);
                fonts.extend(named.iter().filter_map(|lead| match lead {
                    Drawn::Outlines(font) => Some(*font),
                    _ => None,
                }));
            }
            fonts.sort_unstable();
            fonts.dedup();
            let modes = match mode {
                Some(mode) if !self.unbalanced => std::slice::from_ref(mode),
                _ => &any_mode,
            };
            total = total.add(outlines.cost(fonts, text, modes)?);
        }
        Ok(total)
    }

    fn leads<'w>(&'w self, names: Option<&'w Names>, kind: Kind, name: &[u8]) -> &'w [Drawn] {
        names
            .unwrap_or(&self.all)
            .of(kind)
            .get(name)
            .map_or(&[], Vec::as_slice)
    }

    fn name_cost<'w>(
        &'w self,
        names: Option<&'w Names>,
        kind: Kind,
        name: &'w [u8],
        depth: usize,
        costs: &mut Costs<'w>,
    ) -> Result<Cost, ExtensionError> {
        if names.is_none()
            && let Some(known) = costs.shared.get(&(kind, name))
        {
            return Ok(*known);
        }
        let mut most = Cost::default();
        for lead in self.leads(names, kind, name) {
            most = most.max(match (kind, lead) {
                (Kind::State, Drawn::Glyph(_)) | (_, Drawn::Outlines(_)) => Cost::default(),
                _ => self.cost_of(kind, *lead, depth, costs)?,
            });
        }
        if names.is_none() {
            costs.shared.insert((kind, name), most);
        }
        Ok(most)
    }

    fn cost_of<'w>(
        &'w self,
        kind: Kind,
        drawn: Drawn,
        depth: usize,
        costs: &mut Costs<'w>,
    ) -> Result<Cost, ExtensionError> {
        let Drawn::Object(id) = drawn else {
            return self.cost(drawn, depth + 1, costs);
        };
        if kind == Kind::XObject
            && let Some(image) = self.images.get(&id)
        {
            return Ok(*image);
        }
        if self.contents.contains_key(&drawn) {
            return self.cost(drawn, depth + 1, costs);
        }
        match self.xref.get::<Object<'_>>(id) {
            Some(Object::Stream(_)) => Err(ExtensionError::Budget(format!(
                "the page draws object {} {}, whose cost is not known",
                id.obj_number, id.gen_number
            ))),
            Some(Object::Dict(_)) if kind == Kind::Pattern => Ok(ONE_DRAW),
            _ => Ok(Cost::default()),
        }
    }
}

fn object_of(value: &MaybeRef<Object<'_>>) -> Option<Drawn> {
    value
        .as_obj_ref()
        .map(|reference| Drawn::Object(reference.into()))
}

const ONE_DRAW: Cost = Cost {
    draws: 1,
    ..NOTHING
};

const ONE_GLYPH: Cost = Cost {
    places: 1,
    ..ONE_DRAW
};

/// The bytes of a dictionary and of the resources hayro-syntax parses along with it.
fn parsed(dict: &Dict<'_>) -> u64 {
    let mut total = dict.data().len() as u64;
    if let Some(resources) = dict.get::<Dict<'_>>(b"Resources") {
        total = total.saturating_add(resources.data().len() as u64);
        for (category, _) in CATEGORIES {
            let named = resources.get::<Dict<'_>>(category);
            total = total.saturating_add(named.map_or(0, |named| named.data().len() as u64));
        }
    }
    total
}

const MAX_BYTES_PER_PIXEL: u64 = 8;

const MAX_CAPPED_COMPONENTS: u64 = 4;

const MAX_NESTED_SPACES: usize = 8;

#[derive(Clone, Copy)]
struct Sized {
    pixels: u64,
    decoded_pixels: u64,
    codec_components: u64,
    sample_bytes_per_pixel: u64,
    other_codec_bytes: u64,
    rewritten_as_8_bit: bool,
    read: u64,
}

impl Sized {
    /// One draw, written as a PNG of `channels` in base64.
    fn drawn(self, channels: u64) -> Cost {
        Cost {
            draws: 1,
            pixels: self.decoded_pixels,
            image_data: self.pixels.saturating_mul(channels).saturating_mul(4) / 3,
            read: self.read,
            ..NOTHING
        }
    }

    fn held_per_pixel(self, components: Option<u64>, output: u64) -> u64 {
        let unpacked = if self.rewritten_as_8_bit {
            components.unwrap_or(MAX_CAPPED_COMPONENTS)
        } else {
            0
        };
        let held = self.sample_bytes_per_pixel + unpacked + output;
        match components {
            None => held.max(MAX_BYTES_PER_PIXEL),
            // hayro-interpret converts them through an alternate space of up to four components.
            Some(components) if components.max(self.codec_components) > MAX_CAPPED_COMPONENTS => {
                held + MAX_CAPPED_COMPONENTS
            }
            Some(_) => held.min(MAX_BYTES_PER_PIXEL),
        }
    }
}

/// The key hayro-interpret takes an image's mask from.
fn mask_key(dict: &Dict<'_>) -> Option<&'static [u8]> {
    [b"SMask".as_slice(), b"Mask"]
        .into_iter()
        .find(|key| dict.get::<Stream<'_>>(key).is_some())
}

fn is_device_n(array: &Array<'_>) -> bool {
    array
        .iter::<Object<'_>>()
        .next()
        .and_then(Object::into_name)
        .is_some_and(|name| name.as_ref() == b"DeviceN")
}

/// The components hayro-interpret 0.9.0 (`ColorSpaceType::new`) reads a pixel of `space` as, or
/// `None` for a name it looks up in the resources.
fn components(space: Object<'_>, depth: usize) -> Option<u64> {
    let array = match space {
        Object::Name(name) => {
            return match name.as_ref() {
                b"DeviceGray" | b"G" => Some(1),
                b"DeviceRGB" | b"RGB" | b"Pattern" => Some(3),
                b"DeviceCMYK" | b"CMYK" | b"CalCMYK" => Some(4),
                _ => None,
            };
        }
        Object::Array(array) if depth < MAX_NESTED_SPACES => array,
        _ => return Some(1),
    };
    let mut items = array.iter::<Object<'_>>();
    let family = items.next().and_then(Object::into_name);
    Some(match (family.as_deref(), items.next()) {
        (Some(b"DeviceRGB" | b"RGB" | b"CalRGB" | b"Lab"), _) => 3,
        (Some(b"DeviceCMYK" | b"CMYK" | b"CalCMYK"), _) => 4,
        (Some(b"Pattern"), inner) => inner
            .and_then(|space| components(space, depth + 1))
            .unwrap_or(3),
        // The alternate space stands in for a profile that does not load.
        (Some(b"ICCBased"), Some(Object::Stream(profile))) => profile
            .dict()
            .get::<Object<'_>>(b"Alternate")
            .and_then(|space| components(space, depth + 1))
            .max(profile.dict().get::<u32>(b"N").map(u64::from))
            .unwrap_or(1),
        (Some(b"DeviceN"), Some(Object::Array(names))) => names.iter::<Name<'_>>().count() as u64,
        _ => 1,
    })
}

fn declared_size(dict: &Dict<'_>) -> (u32, u32) {
    let side = |short: &[u8], long: &[u8]| {
        dict.get::<u32>(short)
            .or_else(|| dict.get::<u32>(long))
            .unwrap_or(0)
    };
    (side(b"W", b"Width"), side(b"H", b"Height"))
}

/// Sizes an image the way hayro's decoders do, from the `input` of its codec (the codec, the bytes
/// it reads and its decode parameters): JPEG and JPEG 2000 from the codestream, JBIG2 from the
/// embedded page, CCITT from `/Columns` and the height or `/Rows`, others from the dictionary. A
/// coded size the codec's own parser cannot read fails decoding the same way, so the dictionary
/// size stands.
///
/// # Errors
/// [`ExtensionError::Budget`] for a CCITT image without a row count, which hayro grows per row.
fn image_size(
    dict: &Dict<'_>,
    input: Option<(Filter, &[u8], &Dict<'_>)>,
) -> Result<Sized, ExtensionError> {
    let (width, height) = declared_size(dict);
    let declared = u64::from(width) * u64::from(height);
    let decode_array = dict.contains_key(b"D") || dict.contains_key(b"Decode");
    let Some((filter, data, params)) = input else {
        let bits = dict
            .get::<u8>(b"BPC")
            .or_else(|| dict.get::<u8>(b"BitsPerComponent"));
        return Ok(Sized {
            pixels: declared,
            decoded_pixels: declared,
            other_codec_bytes: 0,
            codec_components: 0,
            sample_bytes_per_pixel: 0,
            rewritten_as_8_bit: bits != Some(8) || decode_array,
            read: 0,
        });
    };
    let area = |width: u32, height: u32| u64::from(width) * u64::from(height);
    let mut channels = 1;
    let mut samples = 1;
    let (mut region_pixels, mut region_bytes) = (0, 0);
    let (coded, per_pixel) = match filter {
        Filter::DctDecode => match jpeg_drawn_size(data, width, height) {
            Some(jpeg) => {
                channels = jpeg.components;
                // zune-jpeg keeps the 16-bit coefficients of a progressive JPEG.
                samples = if jpeg.progressive {
                    3 * channels
                } else {
                    channels
                };
                (area(jpeg.width, jpeg.height), 0)
            }
            None => (0, 0),
        },
        Filter::JpxDecode => {
            let settings = hayro_jpeg2000::DecodeSettings {
                resolve_palette_indices: false,
                strict: false,
                target_resolution: None,
            };
            match hayro_jpeg2000::Image::new(data, &settings) {
                Ok(image) => {
                    channels = jpeg_2000_components(data);
                    samples = channels;
                    // One 32-bit sample per pixel and component.
                    (area(image.width(), image.height()), 4 * channels)
                }
                Err(_) => (0, 0),
            }
        }
        Filter::Jbig2Decode => {
            match hayro_jbig2::Page::new_embedded(
                data,
                None,
                &hayro_jbig2::DecodeSettings::default(),
            ) {
                Ok(page) => {
                    let regions = jbig2_regions(data);
                    region_pixels = regions.pixels;
                    region_bytes = regions.bytes;
                    (area(page.width(), page.height()), 1)
                }
                Err(_) => (0, 0),
            }
        }
        Filter::CcittFaxDecode => {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "hayro-syntax 0.9.0 narrows the column count to u32 so"
            )]
            let columns = params.get::<usize>(b"Columns").unwrap_or(1728) as u32;
            let rows = if height > 0 {
                height
            } else {
                params.get::<u32>(b"Rows").unwrap_or(0)
            };
            if rows == 0 {
                return Err(ExtensionError::Budget(
                    "the page holds a CCITT image whose row count is not given".into(),
                ));
            }
            (area(columns, rows), 0)
        }
        _ => (0, 0),
    };
    let pixels = declared.max(coded);
    Ok(Sized {
        pixels,
        decoded_pixels: pixels.max(region_pixels),
        other_codec_bytes: coded.saturating_mul(per_pixel).max(region_bytes),
        codec_components: channels,
        sample_bytes_per_pixel: samples,
        rewritten_as_8_bit: decode_array,
        read: 0,
    })
}

/// The components hayro-jpeg2000 0.5.0 decodes a plane for: those of the `SIZ` marker of the last
/// codestream box. A palette leaves only one of them in its color space.
fn jpeg_2000_components(data: &[u8]) -> u64 {
    // ITU-T T.800 A.5.1: `Csiz` follows the markers, `Lsiz`, `Rsiz` and eight 32-bit sizes.
    const CSIZ: usize = 40;
    let mut codestream = data;
    let mut rest = data;
    while !data.starts_with(&[0xff, 0x4f])
        && let Some((header, body)) = rest.split_first_chunk::<8>()
    {
        let (length, kind) = header.split_at(4);
        let (body, length) = match u32::from_be_bytes(length.try_into().unwrap_or_default()) {
            0 => (body, body.len()),
            1 => {
                let Some((long, body)) = body.split_first_chunk::<8>() else {
                    break;
                };
                let length = u64::from_be_bytes(*long).saturating_sub(16);
                (body, usize::try_from(length).unwrap_or(usize::MAX))
            }
            length => (body, (length as usize).saturating_sub(8)),
        };
        let (content, after) = body.split_at(length.min(body.len()));
        if kind == b"jp2c" {
            codestream = content;
        }
        rest = after;
    }
    match codestream.get(CSIZ..CSIZ + 2) {
        Some(&[high, low]) => u64::from(u16::from_be_bytes([high, low])).max(1),
        _ => 1,
    }
}

#[derive(Default)]
struct Jbig2Regions {
    pixels: u64,
    bytes: u64,
}

/// What hayro-jbig2 0.4.0 allocates for the regions an image codes, each of its own size whatever
/// the size of the page: one bit a pixel, and for a halftone 32 bits a cell of its grid.
fn jbig2_regions(data: &[u8]) -> Jbig2Regions {
    let mut regions = Jbig2Regions::default();
    let mut rest = data;
    while let Some((kind, segment, after)) = jbig2_segment(rest) {
        rest = after;
        // ITU-T T.88 7.3: the region segments, those of halftones apart.
        let halftone = matches!(kind, 20 | 22 | 23);
        if !halftone && !matches!(kind, 4 | 6 | 7 | 36 | 38 | 39 | 40 | 42 | 43) {
            continue;
        }
        let area = |at: usize| {
            let side = |at: usize| {
                let bytes = segment.get(at..at + 4)?.try_into().ok()?;
                Some(u64::from(u32::from_be_bytes(bytes)))
            };
            side(at)
                .zip(side(at + 4))
                .map_or(0, |(width, height)| width.saturating_mul(height))
        };
        let region = area(0);
        // 7.4.5.1: the grid follows the region information and the flags.
        let grid = if halftone { area(18) } else { 0 };
        regions.pixels = regions.pixels.saturating_add(region).saturating_add(grid);
        regions.bytes = regions
            .bytes
            .saturating_add(region / 8)
            .saturating_add(grid.saturating_mul(4));
    }
    regions
}

/// The type and data of the segment `data` starts with, and what follows it (ITU-T T.88 7.2).
fn jbig2_segment(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (number, rest) = data.split_first_chunk::<4>()?;
    let number = u32::from_be_bytes(*number);
    let (&[flags], rest) = rest.split_first_chunk::<1>()?;
    let (referred, rest) = match *rest.first()? >> 5 {
        count @ 0..=4 => (usize::from(count), &rest[1..]),
        7 => {
            let (count, rest) = rest.split_first_chunk::<4>()?;
            let count = (u32::from_be_bytes(*count) & 0x1fff_ffff) as usize;
            (count, rest.get((count + 1).div_ceil(8)..)?)
        }
        _ => return None,
    };
    let number_bytes = match number {
        0..=256 => 1,
        257..=65536 => 2,
        _ => 4,
    };
    let page_bytes = if flags & 0x40 == 0 { 1 } else { 4 };
    let rest = rest.get(
        referred
            .checked_mul(number_bytes)?
            .checked_add(page_bytes)?..,
    )?;
    let (length, rest) = rest.split_first_chunk::<4>()?;
    let length = match u32::from_be_bytes(*length) {
        u32::MAX => jbig2_unknown_length(rest)?,
        length => length as usize,
    };
    Some((flags & 0x3f, rest.get(..length)?, &rest[length..]))
}

/// ITU-T T.88 7.2.7: a generic region of unknown length ends at a marker of its coding and a row
/// count of four bytes.
fn jbig2_unknown_length(data: &[u8]) -> Option<usize> {
    let flags = *data.get(17)?;
    let (from, marker) = match (flags & 1, flags >> 1 & 3, flags & 0x10) {
        (1, _, _) => (18, [0, 0]),
        (_, 0, 0) => (18 + 8, [0xff, 0xac]),
        (_, 0, _) => (18 + 24, [0xff, 0xac]),
        _ => (18 + 2, [0xff, 0xac]),
    };
    data.get(from..)?
        .windows(6)
        .position(|window| window.starts_with(&marker))
        .map(|at| from + at + 6)
}

struct DrawnJpeg {
    width: u32,
    height: u32,
    components: u64,
    progressive: bool,
}

/// The size hayro-syntax 0.9.0 decodes a JPEG at: as `maybe_patch_jpeg_dimensions` does, one that
/// codes more pixels than its dictionary declares gets the declared size written into its header.
fn jpeg_drawn_size(data: &[u8], width: u32, height: u32) -> Option<DrawnJpeg> {
    let (Ok(declared_width), Ok(declared_height)) = (u16::try_from(width), u16::try_from(height))
    else {
        return None;
    };
    let frame = jpeg_frame_header(data)?;
    let side = |at: usize| {
        Some(u32::from(u16::from_be_bytes([
            *data.get(at)?,
            *data.get(at + 1)?,
        ])))
    };
    let coded = u64::from(side(frame + 7)?) * u64::from(side(frame + 5)?);
    let (width, height) = if coded <= u64::from(width) * u64::from(height) {
        jpeg_size(data)?
    } else {
        let mut patched = data.to_vec();
        patched[frame + 5..frame + 7].copy_from_slice(&declared_height.to_be_bytes());
        patched[frame + 7..frame + 9].copy_from_slice(&declared_width.to_be_bytes());
        jpeg_size(&patched)?
    };
    Some(DrawnJpeg {
        width,
        height,
        components: u64::from(*data.get(frame + 9)?).clamp(1, 4),
        // ITU-T T.81 Table B.1: SOF2, SOF6, SOF10 and SOF14 are the progressive frames.
        progressive: data[frame + 1] & 0b11 == 0b10,
    })
}

/// Where hayro-syntax 0.9.0 (`find_sof_marker`) finds the frame header.
fn jpeg_frame_header(data: &[u8]) -> Option<usize> {
    let mut at = 0_usize;
    while at + 1 < data.len() {
        if data[at] != 0xff {
            at += 1;
            continue;
        }
        match data[at + 1] {
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => return Some(at),
            0xff => at += 1,
            0xd8 | 0xd9 | 0x01 | 0x00 => at += 2,
            _ => {
                let length = [*data.get(at + 2)?, *data.get(at + 3)?];
                at += 2 + usize::from(u16::from_be_bytes(length));
            }
        }
    }
    None
}

/// The filters of a stream with the decode parameters of each, as hayro-syntax 0.9.0 reads them
/// (`Stream::filters_and_params`): a single filter name takes a parameter dictionary, a filter
/// array takes the entry at its own place in a parameter array, and a name hayro does not know is
/// dropped after taking its entry. A filter without a dictionary decodes with an empty one.
fn filters_and_params<'o>(dict: &Dict<'o>) -> Vec<(Filter, Dict<'o>)> {
    let either = |short: &[u8], long: &[u8]| {
        dict.get::<Name<'_>>(short)
            .or_else(|| dict.get::<Name<'_>>(long))
    };
    if let Some(filter) = either(b"F", b"Filter").and_then(|name| filter_named(&name)) {
        let params = dict
            .get::<Dict<'o>>(b"DP")
            .or_else(|| dict.get::<Dict<'o>>(b"DecodeParms"))
            .unwrap_or_default();
        return vec![(filter, params)];
    }
    let Some(filters) = dict
        .get::<Array<'o>>(b"F")
        .or_else(|| dict.get::<Array<'o>>(b"Filter"))
    else {
        return Vec::new();
    };
    let mut params = dict
        .get::<Array<'o>>(b"DP")
        .or_else(|| dict.get::<Array<'o>>(b"DecodeParms"))
        .map(|params| params.iter::<Object<'o>>());
    let mut paired = Vec::new();
    for name in filters.iter::<Name<'_>>() {
        let params = params
            .as_mut()
            .and_then(Iterator::next)
            .and_then(Object::into_dict)
            .unwrap_or_default();
        if let Some(filter) = filter_named(&name) {
            paired.push((filter, params));
        }
    }
    paired
}

/// A filter by its name or the abbreviation an inline image may use, as hayro-syntax 0.9.0
/// `Filter::from_name` reads it.
fn filter_named(name: &[u8]) -> Option<Filter> {
    Some(match name {
        b"ASCIIHexDecode" | b"AHx" => Filter::AsciiHexDecode,
        b"ASCII85Decode" | b"A85" => Filter::Ascii85Decode,
        b"LZWDecode" | b"LZW" => Filter::LzwDecode,
        b"FlateDecode" | b"Fl" => Filter::FlateDecode,
        b"RunLengthDecode" | b"RL" => Filter::RunLengthDecode,
        b"CCITTFaxDecode" | b"CCF" => Filter::CcittFaxDecode,
        b"JBIG2Decode" => Filter::Jbig2Decode,
        b"DCTDecode" | b"DCT" => Filter::DctDecode,
        b"JPXDecode" => Filter::JpxDecode,
        b"Crypt" => Filter::Crypt,
        _ => return None,
    })
}

fn too_many_pixels() -> ExtensionError {
    ExtensionError::Budget(format!(
        "the page's images decode to more than {MAX_SOURCE_IMAGE_PIXELS} pixels"
    ))
}

fn too_much_content() -> ExtensionError {
    ExtensionError::Budget(format!(
        "the page's content streams decode to more than {MAX_CONTENT_BYTES} bytes"
    ))
}

fn too_much_decoded() -> ExtensionError {
    ExtensionError::Budget(format!(
        "the page's streams decode to more than {MAX_DECODED_BYTES} bytes"
    ))
}

pub(super) enum Decoded<'o> {
    /// The decoded bytes, kept for content streams.
    Bytes(Vec<u8>),
    /// How many bytes it decodes to.
    Length(u64),
    /// Ends in an image codec, counted by its pixels.
    Image {
        codec: Filter,
        coded: Cow<'o, [u8]>,
        params: Dict<'o>,
        /// Whether another filter decoded `coded`, rather than it being the stream's own bytes.
        pre_codec: bool,
    },
}

/// Decodes `stream` through its filters, never past `left` bytes at any step. Predictors only
/// shrink data, so they are not applied. A filter hayro does not read decodes to nothing.
///
/// # Errors
/// [`ExtensionError::Budget`] past `left`, and [`ExtensionError::Unsupported`] for an image codec
/// another filter follows.
fn decode<'o>(stream: &Stream<'o>, left: u64, keep: bool) -> Result<Decoded<'o>, ExtensionError> {
    decode_data(stream.dict(), stream.raw_data(), left, keep)
}

pub(super) fn decode_data<'o>(
    dict: &Dict<'o>,
    mut data: Cow<'o, [u8]>,
    left: u64,
    keep: bool,
) -> Result<Decoded<'o>, ExtensionError> {
    let mut filters = filters_and_params(dict);
    if filters
        .first()
        .is_some_and(|(filter, _)| *filter == Filter::Crypt)
    {
        filters.remove(0);
    }
    let limit = usize::try_from(left).unwrap_or(usize::MAX);
    let count = filters.len();
    for (index, (filter, params)) in filters.into_iter().enumerate() {
        let last = index + 1 == count;
        data = Cow::Owned(match filter {
            Filter::FlateDecode if last && !keep => return inflated_length(&data, left),
            Filter::FlateDecode => inflate(&data, limit)?,
            Filter::AsciiHexDecode => ascii_hex(&data),
            Filter::Ascii85Decode => ascii_85(&data, limit)?,
            Filter::RunLengthDecode => run_length(&data, limit)?,
            Filter::LzwDecode => {
                let early = params
                    .get::<u8>(b"EarlyChange")
                    .is_none_or(|early| early != 0);
                lzw(&data, early, limit)?
            }
            Filter::DctDecode
            | Filter::JpxDecode
            | Filter::Jbig2Decode
            | Filter::CcittFaxDecode => {
                if !last {
                    return Err(ExtensionError::Unsupported(
                        "an image codec of the PDF is followed by another filter".into(),
                    ));
                }
                return Ok(Decoded::Image {
                    codec: filter,
                    coded: data,
                    params,
                    pre_codec: index > 0,
                });
            }
            Filter::Crypt => Vec::new(),
        });
    }
    if data.len() > limit {
        return Err(too_much_decoded());
    }
    Ok(if keep {
        Decoded::Bytes(data.into_owned())
    } else {
        Decoded::Length(data.len() as u64)
    })
}

/// Inflates zlib data, or raw deflate when zlib fails as hayro does, and answers the length and,
/// when `keep`, the bytes. hayro's last decoder ignores the zlib checksum and reads past damage,
/// so a wrong checksum reads as the deflate after the header and damaged data is refused.
fn inflated(data: &[u8], left: u64, keep: bool) -> Result<(u64, Vec<u8>), ExtensionError> {
    let after_header = data.get(2..).unwrap_or_default();
    let mut buffer = vec![0; 64 * 1024];
    for attempt in 0..3 {
        let mut reader: Box<dyn std::io::Read> = match attempt {
            0 => Box::new(flate2::bufread::ZlibDecoder::new(data)),
            1 => Box::new(flate2::bufread::DeflateDecoder::new(data)),
            _ => Box::new(flate2::bufread::DeflateDecoder::new(after_header)),
        };
        let mut kept = Vec::new();
        let mut total = 0_u64;
        let finished = loop {
            match reader.read(&mut buffer) {
                Ok(0) => break true,
                Ok(read) => {
                    total += read as u64;
                    if total > left {
                        return Err(too_much_decoded());
                    }
                    if keep {
                        kept.extend_from_slice(&buffer[..read]);
                    }
                }
                Err(_) => break false,
            }
        };
        if finished {
            return Ok((total, kept));
        }
    }
    Err(ExtensionError::Malformed(
        "a FlateDecode stream of the page is damaged".into(),
    ))
}

fn inflated_length(data: &[u8], left: u64) -> Result<Decoded<'static>, ExtensionError> {
    inflated(data, left, false).map(|(length, _)| Decoded::Length(length))
}

fn inflate(data: &[u8], limit: usize) -> Result<Vec<u8>, ExtensionError> {
    inflated(data, limit as u64, true).map(|(_, bytes)| bytes)
}

fn ascii_hex(data: &[u8]) -> Vec<u8> {
    let digits = data
        .iter()
        .take_while(|&&byte| byte != b'>')
        .filter_map(|&byte| char::from(byte).to_digit(16))
        .collect::<Vec<_>>();
    digits
        .chunks(2)
        .map(|pair| u8::try_from(pair[0] * 16 + pair.get(1).copied().unwrap_or(0)).unwrap_or(0))
        .collect()
}

fn ascii_85(data: &[u8], limit: usize) -> Result<Vec<u8>, ExtensionError> {
    let mut output = Vec::new();
    let mut group = Vec::with_capacity(5);
    let flush = |group: &[u32], output: &mut Vec<u8>| {
        let value = (0..5).fold(0_u32, |value, index| {
            value
                .wrapping_mul(85)
                .wrapping_add(group.get(index).copied().unwrap_or(84))
        });
        output.extend_from_slice(&value.to_be_bytes()[..group.len().saturating_sub(1)]);
    };
    for &byte in data {
        match byte {
            b'~' => break,
            b'z' if group.is_empty() => output.extend_from_slice(&[0; 4]),
            b'!'..=b'u' => {
                group.push(u32::from(byte - b'!'));
                if group.len() == 5 {
                    flush(&group, &mut output);
                    group.clear();
                }
            }
            _ => {}
        }
        if output.len() > limit {
            return Err(too_much_decoded());
        }
    }
    if group.len() > 1 {
        flush(&group, &mut output);
    }
    Ok(output)
}

fn run_length(data: &[u8], limit: usize) -> Result<Vec<u8>, ExtensionError> {
    let mut output = Vec::new();
    let mut at = 0;
    while let Some(&length) = data.get(at) {
        match length {
            0..=127 => {
                let end = (at + 2 + usize::from(length)).min(data.len());
                output.extend_from_slice(&data[at + 1..end]);
                at = end;
            }
            128 => break,
            _ => {
                let Some(&byte) = data.get(at + 1) else { break };
                output.resize(output.len() + 257 - usize::from(length), byte);
                at += 2;
            }
        }
        if output.len() > limit {
            return Err(too_much_decoded());
        }
    }
    Ok(output)
}

/// A code past 257 is the previous code's string plus one byte, so each is an output range.
fn lzw(data: &[u8], early_change: bool, limit: usize) -> Result<Vec<u8>, ExtensionError> {
    const CLEAR: usize = 256;
    const END: usize = 257;
    let mut output = Vec::<u8>::new();
    let mut table = Vec::<(usize, usize)>::new();
    let mut previous: Option<(usize, usize)> = None;
    let mut width = 9;
    let (mut bits, mut held) = (0_u32, 0_u32);
    for &byte in data {
        bits = (bits << 8) | u32::from(byte);
        held += 8;
        while held >= width {
            held -= width;
            let code = ((bits >> held) & ((1 << width) - 1)) as usize;
            bits &= (1 << held) - 1;
            if code == CLEAR {
                table.clear();
                previous = None;
                width = 9;
                continue;
            }
            if code == END {
                return Ok(output);
            }
            let start = output.len();
            let entry = if code < CLEAR {
                output.push(u8::try_from(code).unwrap_or(0));
                (start, 1)
            } else if let Some(&(at, length)) = table.get(code - 258) {
                output.extend_from_within(at..at + length);
                (start, length)
            } else if let (Some((at, length)), true) = (previous, code - 258 == table.len()) {
                output.extend_from_within(at..at + length);
                output.push(output[at]);
                (start, length + 1)
            } else {
                return Ok(output);
            };
            if let Some((at, length)) = previous
                && table.len() + 258 < 4096
            {
                table.push((at, length + 1));
            }
            previous = Some(entry);
            let next = table.len() + 258 + usize::from(early_change);
            width = match next {
                ..512 => 9,
                512..1024 => 10,
                1024..2048 => 11,
                _ => 12,
            };
            if output.len() > limit {
                return Err(too_much_decoded());
            }
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use hayro_svg::hayro_syntax::Filter;
    use hayro_svg::hayro_syntax::content::TypedIter;
    use hayro_svg::hayro_syntax::content::ops::TypedInstruction;

    use super::{ascii_85, ascii_hex, filters_and_params, lzw, run_length};

    fn inline_filters(entries: &str) -> (Vec<Filter>, Vec<(Filter, Option<u32>)>) {
        let content = format!("BI /W 1 /H 1 /CS /G /BPC 8 {entries} ID \x00 EI");
        let mut operations = TypedIter::new(content.as_bytes());
        let Some(TypedInstruction::InlineImage(inline)) = operations.next() else {
            panic!("no inline image in {content}");
        };
        let paired = filters_and_params(inline.0.dict())
            .into_iter()
            .map(|(filter, params)| (filter, params.get::<u32>(b"Columns")))
            .collect();
        (inline.0.filters().to_vec(), paired)
    }

    #[test]
    fn filters_and_their_parameters_are_paired_as_hayro_reads_them() {
        let forms = [
            (
                "/F /CCF /DP << /Columns 7 >>",
                vec![(Filter::CcittFaxDecode, Some(7))],
            ),
            (
                "/Filter /CCITTFaxDecode /DecodeParms << /Columns 1 >> /DP << /Columns 7 >>",
                vec![(Filter::CcittFaxDecode, Some(7))],
            ),
            (
                "/F [/CCF] /DP << /Columns 7 >>",
                vec![(Filter::CcittFaxDecode, None)],
            ),
            (
                "/Filter [/AHx /CCF] /DecodeParms [null << /Columns 7 >>]",
                vec![
                    (Filter::AsciiHexDecode, None),
                    (Filter::CcittFaxDecode, Some(7)),
                ],
            ),
            (
                "/F [/Foo /CCF] /DP [<< /Columns 1 >> << /Columns 7 >>]",
                vec![(Filter::CcittFaxDecode, Some(7))],
            ),
            ("/F /Foo /Filter [/Fl]", vec![(Filter::FlateDecode, None)]),
            (
                "/F [/AHx /A85 /LZW /Fl /RL /CCF /DCT]",
                [
                    Filter::AsciiHexDecode,
                    Filter::Ascii85Decode,
                    Filter::LzwDecode,
                    Filter::FlateDecode,
                    Filter::RunLengthDecode,
                    Filter::CcittFaxDecode,
                    Filter::DctDecode,
                ]
                .map(|filter| (filter, None))
                .to_vec(),
            ),
        ];
        for (entries, expected) in forms {
            let (filters, paired) = inline_filters(entries);
            assert_eq!(paired, expected, "{entries}");
            assert_eq!(
                paired.iter().map(|(filter, _)| *filter).collect::<Vec<_>>(),
                filters,
                "{entries}"
            );
        }
    }

    #[test]
    fn the_text_and_run_length_filters_decode_as_the_spec_shows() {
        assert_eq!(ascii_hex(b"48 65 6c6C6\n>99"), b"Hell\x60");
        assert_eq!(
            ascii_85(b"87cURD]i,\"Ebo80~>", 64).expect("decoded"),
            b"Hello World!"
        );
        assert_eq!(ascii_85(b"z!!~>", 64).expect("decoded"), [0, 0, 0, 0, 0]);
        assert_eq!(
            run_length(&[2, b'a', b'b', b'c', 253, b'x', 128], 64).expect("decoded"),
            b"abcxxxx"
        );
        assert!(run_length(&[129, 0, 129, 0], 200).is_err());
    }

    #[test]
    fn lzw_decodes_the_spec_example_within_its_limit() {
        // PDF 32000-1:2008 7.4.4.2: "-----A---B" with EarlyChange 1.
        let coded = [0x80, 0x0b, 0x60, 0x50, 0x22, 0x0c, 0x0c, 0x85, 0x01];
        assert_eq!(lzw(&coded, true, 64).expect("decoded"), b"-----A---B");
        assert!(lzw(&coded, true, 4).is_err());
    }
}
