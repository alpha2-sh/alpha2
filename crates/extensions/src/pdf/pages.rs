//! Bounds what hayro-syntax 0.9.0 builds for the pages of a document while it opens it: every page
//! holds its dictionary, its resources and seven dictionaries of those, which are read again for
//! every page that names or inherits them.

use std::collections::HashMap;
use std::ops::Add;

use hayro_svg::hayro_syntax::object::{Array, Dict, MaybeRef, Name, Object};
use hayro_svg::hayro_syntax::reader::{Reader, ReaderContext, ReaderExt as _};

use super::load::{MAX_KIDS, compound, regular, too_many_pages};
use crate::api::ExtensionError;

const MAX_HELD_BYTES: u64 = 512 * 1024 * 1024;

const MAX_READ_BYTES: u64 = 256 * 1024 * 1024;

const PAGE_BYTES: u64 = 512;

const DICT_BYTES: u64 = 128;

/// A `(Name, usize)` of hayro-syntax's `Dict` with the control byte of `hashbrown`.
const SLOT_BYTES: u64 = 49;

/// hayro-syntax makes room for eight entries, which takes a table of 16 slots.
const FEWEST_SLOTS: u64 = 16;

const RESOURCES: [&[u8]; 7] = [
    b"ExtGState",
    b"Font",
    b"ColorSpace",
    b"XObject",
    b"Pattern",
    b"Shading",
    b"Properties",
];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Place {
    pub(super) text: u32,
    pub(super) at: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Definition {
    pub(super) number: u32,
    pub(super) place: Place,
}

pub(super) struct Objects<'a> {
    pub(super) texts: Vec<&'a [u8]>,
    pub(super) definitions: Vec<Definition>,
    pub(super) contents: Vec<Place>,
    pub(super) trees: Vec<u32>,
}

/// # Errors
/// [`ExtensionError::Budget`].
pub(super) fn check_pages(mut objects: Objects<'_>) -> Result<(), ExtensionError> {
    objects.definitions.sort_unstable();
    objects.definitions.dedup();
    let mut pages = Pages {
        objects: &objects,
        values: HashMap::new(),
        resources: HashMap::new(),
        entered: HashMap::new(),
        kids: Vec::new(),
        visits: 0,
        total: Cost::default(),
    };
    for tree in &objects.trees {
        pages.tree(*tree)?;
    }
    pages.total = Cost::default();
    pages.holders_of_contents()
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Cost {
    held: u64,
    read: u64,
}

impl Cost {
    fn or_more(self, other: Self) -> Self {
        Self {
            held: self.held.max(other.held),
            read: self.read.max(other.read),
        }
    }
}

impl Add for Cost {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            held: self.held.saturating_add(other.held),
            read: self.read.saturating_add(other.read),
        }
    }
}

type Kids<'a> = Box<dyn Iterator<Item = MaybeRef<Object<'a>>> + 'a>;

struct Pages<'a> {
    objects: &'a Objects<'a>,
    values: HashMap<u32, Cost>,
    resources: HashMap<u32, Cost>,
    entered: HashMap<u32, Cost>,
    kids: Vec<(Kids<'a>, Cost)>,
    visits: u64,
    total: Cost,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Root,
    Kid,
}

impl<'a> Pages<'a> {
    fn tree(&mut self, root: u32) -> Result<(), ExtensionError> {
        self.numbered(root, Cost::default(), Part::Root)?;
        while let Some((kids, inherited)) = self.kids.last_mut() {
            let inherited = *inherited;
            match kids.next() {
                None => {
                    self.kids.pop();
                }
                Some(MaybeRef::Ref(kid)) => {
                    self.numbered(kid.obj_number, inherited, Part::Kid)?;
                }
                Some(MaybeRef::NotRef(Object::Dict(kid))) => {
                    self.page(&kid, inherited, Part::Kid)?;
                }
                Some(MaybeRef::NotRef(_)) => {}
            }
        }
        Ok(())
    }

    /// hayro-syntax reads a kid once, with what the first node it finds it under hands down.
    fn numbered(&mut self, number: u32, inherited: Cost, part: Part) -> Result<(), ExtensionError> {
        if let Some(before) = self.entered.get(&number)
            && before.or_more(inherited) == *before
        {
            return Ok(());
        }
        let most = self.entered.entry(number).or_default();
        *most = most.or_more(inherited);
        for place in self.objects.of(number) {
            if let Some(dict) = self.dict(place)? {
                self.page(&dict, inherited, part)?;
            }
        }
        Ok(())
    }

    fn page(&mut self, dict: &Dict<'a>, inherited: Cost, part: Part) -> Result<(), ExtensionError> {
        self.visits += 1;
        if self.visits > MAX_KIDS {
            return Err(too_many_pages());
        }
        let resources = self.cost(dict, inherited)?;
        let is_node = match dict.get_raw::<Name<'_>>(b"Type") {
            Some(MaybeRef::NotRef(kind)) => kind.as_ref() == b"Pages",
            Some(MaybeRef::Ref(_)) => true,
            None => false,
        };
        if !is_node && part == Part::Kid {
            return Ok(());
        }
        match dict.get_raw::<Array<'_>>(b"Kids") {
            Some(MaybeRef::NotRef(kids)) => self.enter(&kids, resources),
            Some(MaybeRef::Ref(kids)) => {
                for place in self.objects.of(kids.obj_number) {
                    if let Some(kids) = self.value(place, b"[")?.and_then(read::<Array<'_>>) {
                        self.enter(&kids, resources)?;
                    }
                }
                Ok(())
            }
            None => Ok(()),
        }
    }

    fn enter(&mut self, kids: &Array<'a>, resources: Cost) -> Result<(), ExtensionError> {
        self.add(Cost {
            held: 0,
            read: kids.data().len() as u64,
        })?;
        self.kids.push((Box::new(kids.raw_iter()), resources));
        Ok(())
    }

    fn cost(&mut self, dict: &Dict<'a>, inherited: Cost) -> Result<Cost, ExtensionError> {
        let mut cost = Cost {
            held: PAGE_BYTES,
            read: 0,
        } + cost_of(dict);
        for key in [b"Type".as_slice(), b"MediaBox", b"CropBox", b"Rotate"] {
            if let Some(value) = dict.get_ref(key) {
                cost.read += self.value_cost(value.obj_number)?.read;
            }
        }
        let resources = match dict.get_raw::<Dict<'_>>(b"Resources") {
            Some(MaybeRef::NotRef(own)) => self.resources_of(&own)?,
            Some(MaybeRef::Ref(own)) => self.numbered_resources(own.obj_number)?.or_more(inherited),
            None => inherited,
        };
        self.add(cost + resources)?;
        Ok(resources)
    }

    fn numbered_resources(&mut self, number: u32) -> Result<Cost, ExtensionError> {
        if let Some(known) = self.resources.get(&number) {
            return Ok(*known);
        }
        let mut cost = self.value_cost(number)?;
        for place in self.objects.of(number) {
            if let Some(dict) = self.dict(place)? {
                cost = cost.or_more(self.resources_of(&dict)?);
            }
        }
        self.resources.insert(number, cost);
        Ok(cost)
    }

    fn resources_of(&mut self, resources: &Dict<'a>) -> Result<Cost, ExtensionError> {
        let mut cost = cost_of(resources);
        for key in RESOURCES {
            cost = cost
                + match resources.get_raw::<Dict<'_>>(key) {
                    Some(MaybeRef::NotRef(names)) => cost_of(&names),
                    Some(MaybeRef::Ref(names)) => self.value_cost(names.obj_number)?,
                    None => Cost::default(),
                };
        }
        Ok(cost)
    }

    fn value_cost(&mut self, number: u32) -> Result<Cost, ExtensionError> {
        if let Some(known) = self.values.get(&number) {
            return Ok(*known);
        }
        let mut cost = Cost::default();
        for place in self.objects.of(number) {
            let (data, at) = self.objects.data(place);
            let read = match data.get(at) {
                Some(b'/') => 1 + regular(&data[at + 1..]).len(),
                Some(_) => compound(data, at).read,
                None => 0,
            };
            self.add(Cost {
                held: 0,
                read: read as u64,
            })?;
            let held = self.dict(place)?.map_or(0, |dict| cost_of(&dict).held);
            cost = cost.or_more(Cost {
                held,
                read: read as u64,
            });
        }
        self.values.insert(number, cost);
        Ok(cost)
    }

    /// Without a readable page tree hayro-syntax takes every dictionary with `/Contents` for a
    /// page.
    fn holders_of_contents(&mut self) -> Result<(), ExtensionError> {
        for definition in &self.objects.definitions {
            let place = definition.place;
            let next = self
                .objects
                .contents
                .partition_point(|contents| *contents < place);
            let holds = self
                .objects
                .contents
                .get(next)
                .is_some_and(|contents| contents.text == place.text);
            if holds
                && let Some(dict) = self.dict(place)?
                && dict.contains_key(b"Contents")
            {
                self.cost(&dict, Cost::default())?;
            }
        }
        Ok(())
    }

    fn dict(&mut self, place: Place) -> Result<Option<Dict<'a>>, ExtensionError> {
        Ok(self.value(place, b"<<")?.and_then(read::<Dict<'_>>))
    }

    fn value(&mut self, place: Place, start: &[u8]) -> Result<Option<&'a [u8]>, ExtensionError> {
        let (data, at) = self.objects.data(place);
        if !data.get(at..).is_some_and(|text| text.starts_with(start)) {
            return Ok(None);
        }
        let value = compound(data, at);
        self.add(Cost {
            held: 0,
            read: value.read as u64,
        })?;
        if table_bytes(value.names) > MAX_HELD_BYTES {
            return Err(too_large());
        }
        Ok(value.end.map(|end| &data[at..end]))
    }

    fn add(&mut self, cost: Cost) -> Result<(), ExtensionError> {
        self.total = self.total + cost;
        if self.total.held > MAX_HELD_BYTES {
            return Err(too_large());
        }
        if self.total.read > MAX_READ_BYTES {
            return Err(ExtensionError::Budget(format!(
                "opening the PDF reads more than {MAX_READ_BYTES} bytes for its pages"
            )));
        }
        Ok(())
    }
}

impl<'a> Objects<'a> {
    fn of(&'a self, number: u32) -> impl Iterator<Item = Place> + 'a {
        let first = self
            .definitions
            .partition_point(|definition| definition.number < number);
        self.definitions[first..]
            .iter()
            .take_while(move |definition| definition.number == number)
            .map(|definition| definition.place)
    }

    fn data(&self, place: Place) -> (&'a [u8], usize) {
        (self.texts[place.text as usize], place.at as usize)
    }
}

fn read<'a, T: hayro_svg::hayro_syntax::reader::Readable<'a>>(text: &'a [u8]) -> Option<T> {
    Reader::new(text).read::<T>(&ReaderContext::dummy())
}

fn cost_of(dict: &Dict<'_>) -> Cost {
    let text = dict.data();
    let escaped = if memchr::memchr(b'#', text).is_some() {
        text.len() as u64
    } else {
        0
    };
    Cost {
        held: DICT_BYTES + table_bytes(dict.keys().count() as u64) + escaped,
        read: text.len() as u64,
    }
}

fn table_bytes(entries: u64) -> u64 {
    let slots = entries
        .saturating_mul(8)
        .div_ceil(7)
        .next_power_of_two()
        .max(FEWEST_SLOTS);
    slots * SLOT_BYTES
}

fn too_large() -> ExtensionError {
    ExtensionError::Budget(format!(
        "the dictionaries the PDF's pages name take more than {MAX_HELD_BYTES} bytes, each page \
         holding its own"
    ))
}
