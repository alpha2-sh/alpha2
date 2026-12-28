//! Bounds what hayro-syntax 0.9.0 decodes and builds while it opens a document, which is before
//! anything of it can be asked: the cross-reference tables, the object streams, and a page for
//! every kid of the page tree.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use hayro_svg::hayro_syntax::object::{
    Array, Dict, MaybeRef, ObjRef, Object, ObjectIdentifier, Stream, String as PdfString,
};
use hayro_svg::hayro_syntax::reader::{Reader, ReaderContext, ReaderExt as _};
use hayro_svg::hayro_syntax::{LoadPdfError, Pdf};
use memchr::{memchr_iter, memchr2, memmem};

use super::pages::{Definition, Objects, Place, check_pages};
use super::scan::{Decoded, decode_data};
use crate::api::ExtensionError;

const MAX_TABLE_BYTES: u64 = 256 * 1024 * 1024;

const MAX_TABLE_ENTRIES: u64 = 1 << 21;

const MAX_LISTED_OBJECTS: u64 = 1 << 22;

/// hayro-syntax builds about 1 KB for every kid before it tells how many pages there are.
pub(super) const MAX_KIDS: u64 = 1 << 18;

/// Without a readable page tree hayro-syntax takes every dictionary with `/Contents` for a page.
const MAX_CONTENT_HOLDERS: u64 = 1 << 20;

const MAX_READS_OF_A_BYTE: u64 = 4;

/// `Vec<(u32, Option<usize>)>` of hayro-syntax's `ObjectStream`.
const LISTED_OBJECT_BYTES: u64 = 24;

/// RFC 1951 3.2.5: the longest match is 258 bytes and takes two bits or more.
const MAX_DEFLATE_RATIO: u64 = 1032;

/// `MAX_OBJECT_NESTING_DEPTH` of hayro-syntax 0.9.0.
const MAX_NESTING: usize = 512;

const ENTRY_BYTES: usize = 20;

const MAX_ENCRYPTIONS: usize = 8;

const MAX_DECRYPTED_DOCUMENTS: usize = 64;

const DECRYPTED_DOCUMENT_BYTES: usize = 64 * 1024 * 1024;

/// # Errors
/// [`ExtensionError::Budget`], and [`ExtensionError::Malformed`] for an object stream too damaged
/// to be measured.
pub(super) fn check_tables(file: &[u8]) -> Result<(), ExtensionError> {
    let mut tables = Tables {
        file,
        objects: Vec::new(),
        read: 0,
        decoded: 0,
        entries: 0,
        listed: 0,
        kids: 0,
        content_holders: 0,
        encrypted: false,
        ciphertexts: Vec::new(),
        stream_holders: HashSet::new(),
        kid_arrays: HashSet::new(),
        listed_arrays: HashMap::new(),
        integers: None,
        texts: Vec::new(),
        definitions: Vec::new(),
        contents: Vec::new(),
        trees: HashSet::new(),
    };
    tables.names(file, 0)?;
    tables.objects()?;
    tables.classic_tables()?;
    let streams = tables.streams()?;
    tables.stream_tables(&streams)?;
    for stream in &streams {
        if tables.is_object_stream(stream) {
            tables.object_stream(stream)?;
        }
    }
    tables.encrypted_object_streams()?;
    tables.indirect_kids()?;
    let Tables {
        texts,
        definitions,
        mut contents,
        trees,
        ..
    } = tables;
    contents.sort_unstable();
    check_pages(Objects {
        texts: std::iter::once(file)
            .chain(texts.iter().map(Vec::as_slice))
            .collect(),
        definitions,
        contents,
        trees: trees.into_iter().collect(),
    })
}

struct Tables<'a> {
    file: &'a [u8],
    objects: Vec<Found>,
    read: u64,
    decoded: u64,
    entries: u64,
    listed: u64,
    kids: u64,
    content_holders: u64,
    encrypted: bool,
    ciphertexts: Vec<Ciphertext<'a>>,
    stream_holders: HashSet<u32>,
    kid_arrays: HashSet<u32>,
    listed_arrays: HashMap<u32, u64>,
    integers: Option<HashMap<u32, Vec<u64>>>,
    texts: Vec<Vec<u8>>,
    definitions: Vec<Definition>,
    contents: Vec<Place>,
    trees: HashSet<u32>,
}

#[derive(Clone, Copy)]
struct Found {
    keyword: usize,
    content: usize,
}

struct Ciphertext<'a> {
    stream: FoundStream,
    data: &'a [u8],
}

#[derive(PartialEq, Eq, Hash)]
struct Encryption<'a> {
    dict: &'a [u8],
    id: Vec<u8>,
}

#[derive(Clone, Copy)]
struct FoundStream {
    object: Option<Found>,
    dict_at: usize,
    dict_end: usize,
    data_at: usize,
    is_table: bool,
    says_object_stream: bool,
}

impl<'a> Tables<'a> {
    fn read(&mut self, bytes: usize) -> Result<(), ExtensionError> {
        self.read += bytes as u64;
        if self.read > MAX_READS_OF_A_BYTE * (self.file.len() as u64 + self.decoded) + (1 << 20) {
            return Err(ExtensionError::Budget(format!(
                "the PDF's objects overlap: reading them takes more than {MAX_READS_OF_A_BYTE} \
                 times the file"
            )));
        }
        Ok(())
    }

    fn add_decoded(&mut self, bytes: u64) -> Result<(), ExtensionError> {
        self.decoded = self.decoded.saturating_add(bytes);
        if self.decoded > MAX_TABLE_BYTES {
            return Err(too_large());
        }
        Ok(())
    }

    fn add_listed(&mut self, objects: u64) -> Result<(), ExtensionError> {
        self.listed += objects;
        if self.listed > MAX_LISTED_OBJECTS {
            return Err(ExtensionError::Budget(format!(
                "the PDF holds more than {MAX_LISTED_OBJECTS} objects"
            )));
        }
        Ok(())
    }

    fn add_kids(&mut self, kids: u64) -> Result<(), ExtensionError> {
        self.kids += kids;
        if self.kids > MAX_KIDS {
            return Err(too_many_pages());
        }
        Ok(())
    }

    fn compound(&mut self, data: &[u8], at: usize) -> Result<Compound, ExtensionError> {
        let compound = compound(data, at);
        self.read(compound.read)?;
        Ok(compound)
    }

    fn objects(&mut self) -> Result<(), ExtensionError> {
        let file = self.file;
        let mut plainly_numbered = true;
        for keyword in memmem::find_iter(file, b"obj") {
            let follows_a_number = keyword
                .checked_sub(1)
                .is_some_and(|before| file[before].is_ascii_digit() || is_space(file[before]));
            if !follows_a_number {
                continue;
            }
            self.add_listed(1)?;
            let content = after_space(file, keyword + 3);
            self.read(content - keyword)?;
            self.objects.push(Found { keyword, content });
            let generation = before_digits(file, before_space(file, keyword));
            let number = before_digits(file, before_space(file, generation));
            match self.identified(number)? {
                Some((read, object))
                    if object == content
                        && !file[..number].ends_with(b".")
                        && !file[..number].ends_with(b"-") =>
                {
                    self.define(read, content);
                }
                _ => plainly_numbered = false,
            }
        }
        if plainly_numbered {
            return Ok(());
        }
        let mut before = b' ';
        for (at, byte) in file.iter().enumerate() {
            if byte.is_ascii_digit() && !before.is_ascii_digit() {
                self.numbered_at(None, at)?;
            }
            before = *byte;
        }
        Ok(())
    }

    fn numbered_at(&mut self, number: Option<u32>, at: usize) -> Result<(), ExtensionError> {
        if let Some((read, content)) = self.identified(at)?
            && number.is_none_or(|number| number == read)
        {
            self.define(read, content);
        }
        Ok(())
    }

    fn identified(&mut self, at: usize) -> Result<Option<(u32, usize)>, ExtensionError> {
        let file = self.file;
        let generation = after_space(file, number_end(file, at));
        let end = number_end(file, generation);
        self.read(end - at)?;
        if end == generation {
            return Ok(None);
        }
        let keyword = after_space(file, end);
        self.read(keyword - end)?;
        Ok(Reader::new_with(file, at)
            .read_without_context::<ObjectIdentifier>()
            .map(|id| (id.obj_number, after_space(file, keyword + 3))))
    }

    fn define(&mut self, number: u32, at: usize) {
        self.definitions.push(Definition {
            number,
            place: place(0, at),
        });
    }

    /// Streams by the dictionary after an object's number, which is where a table points, and any
    /// other dictionary before a `stream` keyword, which only hayro-syntax's repair reads.
    fn streams(&mut self) -> Result<Vec<FoundStream>, ExtensionError> {
        let file = self.file;
        let mut streams = Vec::new();
        let mut claimed = HashSet::new();
        for index in 0..self.objects.len() {
            let object = self.objects[index];
            if let Some(stream) = self.stream_at(object.content)? {
                claimed.insert(stream.data_at);
                streams.push(FoundStream {
                    object: Some(object),
                    ..stream
                });
            }
        }
        let unclaimed = memmem::find_iter(file, b"stream").any(|keyword| {
            !file[..keyword].ends_with(b"end")
                && stream_data_after(file, keyword).is_some_and(|data| !claimed.contains(&data))
        });
        if unclaimed {
            for dict_at in memmem::find_iter(file, b"<<") {
                if let Some(stream) = self.stream_at(dict_at)?
                    && claimed.insert(stream.data_at)
                {
                    streams.push(stream);
                }
            }
        }
        Ok(streams)
    }

    fn stream_at(&mut self, dict_at: usize) -> Result<Option<FoundStream>, ExtensionError> {
        let file = self.file;
        if !file[dict_at..].starts_with(b"<<") {
            return Ok(None);
        }
        let Some(end) = self.compound(file, dict_at)?.end else {
            return Ok(None);
        };
        let keyword = after_space(file, end);
        let Some(data_at) = stream_data_after(file, keyword) else {
            return Ok(None);
        };
        self.read(end - dict_at)?;
        let Some(dict) = self.dict(dict_at, end) else {
            return Ok(None);
        };
        let says_object_stream = match dict.get_raw::<Object<'_>>(b"Type") {
            Some(MaybeRef::NotRef(Object::Name(name))) => name.as_ref() == b"ObjStm",
            Some(MaybeRef::Ref(_)) => true,
            _ => false,
        };
        Ok(Some(FoundStream {
            object: None,
            dict_at,
            dict_end: end,
            data_at,
            is_table: dict.contains_key(b"W") && dict.contains_key(b"Size"),
            says_object_stream: says_object_stream
                || dict.contains_key(b"N") && dict.contains_key(b"First"),
        }))
    }

    fn dict(&self, at: usize, end: usize) -> Option<Dict<'a>> {
        Reader::new(&self.file[at..end]).read::<Dict<'_>>(&ReaderContext::dummy())
    }

    fn is_object_stream(&self, stream: &FoundStream) -> bool {
        stream.says_object_stream
            || stream.object.is_some_and(|object| {
                self.is_numbered(object, |id| self.stream_holders.contains(&id))
            })
    }

    /// Whether an object can be read under a number `wanted` holds for: an offset may point into
    /// the digits of a longer one, and a number written in another way may be any.
    fn is_numbered(&self, object: Found, wanted: impl Fn(u32) -> bool) -> bool {
        match numbers_before(self.file, object.keyword) {
            Some(numbers) => numbers.into_iter().any(wanted),
            None => true,
        }
    }

    fn stream_tables(&mut self, streams: &[FoundStream]) -> Result<(), ExtensionError> {
        for stream in streams.iter().filter(|stream| stream.is_table) {
            let Some(dict) = &self.dict(stream.dict_at, stream.dict_end) else {
                continue;
            };
            let (Some(size), Some([kind, holder, index])) =
                (dict.get::<u32>(b"Size"), dict.get::<[u8; 3]>(b"W"))
            else {
                continue;
            };
            let Some(data) = self.unresolved_data(dict, stream)? else {
                continue;
            };
            self.measure(dict, data, false)?;
            let sections = match dict.get::<Array<'_>>(b"Index") {
                Some(sections) => sections.iter::<(u32, u32)>().collect(),
                None => vec![(0, size)],
            };
            let declared = sections
                .iter()
                .map(|(_, count)| u64::from(*count))
                .sum::<u64>();
            let Some(rows) = self.as_hayro_decodes(stream) else {
                continue;
            };
            // hayro-syntax reads one byte of a type of any width.
            let kind = usize::from(kind > 0);
            let (holder, index) = (usize::from(holder), usize::from(index));
            let width = kind + holder + index;
            if width == 0 {
                continue;
            }
            self.add_entries(declared.min((rows.len() / width) as u64))?;
            let mut rows = rows.chunks_exact(width);
            for (first, count) in sections {
                for (number, row) in (first..=u32::MAX).take(count as usize).zip(&mut rows) {
                    let field = row[kind..kind + holder]
                        .iter()
                        .fold(0_u64, |field, byte| field << 8 | u64::from(*byte));
                    let Ok(field) = u32::try_from(field) else {
                        continue;
                    };
                    match row[..kind] {
                        [] | [1] => self.numbered_at(Some(number), field as usize)?,
                        [2] => {
                            self.stream_holders.insert(field);
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }

    fn classic_tables(&mut self) -> Result<(), ExtensionError> {
        let file = self.file;
        for keyword in memmem::find_iter(file, b"xref") {
            let mut at = keyword + 4;
            while let Some((first, after)) = integer_at(file, at)
                && let Some((count, after)) = integer_at(file, after)
            {
                let rows = &file[after_white_space(file, after)..];
                let valid = rows
                    .as_chunks::<ENTRY_BYTES>()
                    .0
                    .iter()
                    .take(usize::try_from(count).unwrap_or(usize::MAX))
                    .take_while(|row| row[..10].iter().all(u8::is_ascii_digit))
                    .count();
                self.read(valid * ENTRY_BYTES)?;
                self.add_entries(valid as u64)?;
                for (number, row) in
                    (first..=u32::MAX).zip(rows.as_chunks::<ENTRY_BYTES>().0.iter().take(valid))
                {
                    if let Some((offset, _)) = integer_at(row, 0) {
                        self.numbered_at(Some(number), offset as usize)?;
                    }
                }
                if (valid as u64) < u64::from(count) {
                    break;
                }
                at = file.len() - rows.len() + valid * ENTRY_BYTES;
            }
        }
        Ok(())
    }

    fn add_entries(&mut self, entries: u64) -> Result<(), ExtensionError> {
        self.entries += entries;
        if self.entries > MAX_TABLE_ENTRIES {
            return Err(ExtensionError::Budget(format!(
                "the PDF's cross-reference tables hold more than {MAX_TABLE_ENTRIES} entries"
            )));
        }
        Ok(())
    }

    fn object_stream(&mut self, stream: &FoundStream) -> Result<(), ExtensionError> {
        let Some(dict) = &self.dict(stream.dict_at, stream.dict_end) else {
            return Ok(());
        };
        for key in [
            b"F".as_slice(),
            b"Filter",
            b"DP",
            b"DecodeParms",
            b"N",
            b"First",
        ] {
            if dict
                .get_raw::<Object<'_>>(key)
                .is_some_and(|value| refers(&value))
            {
                return Err(ExtensionError::Budget(format!(
                    "an object stream of the PDF names its /{} by reference, so its size is not \
                     known",
                    String::from_utf8_lossy(key)
                )));
            }
        }
        let by_reference = dict.get_ref(b"Length");
        let resolved = match by_reference {
            Some(reference) => self.longest_data_by_reference(stream, reference.obj_number)?,
            None => None,
        };
        let data = match resolved {
            Some(data) => data,
            None => match self.unresolved_data(dict, stream)? {
                Some(data) => data,
                None => return Ok(()),
            },
        };
        if self.encrypted {
            self.ciphertexts.push(Ciphertext {
                stream: *stream,
                data,
            });
        }
        let content = match self.measure(dict, data, self.encrypted)? {
            Some(content) if self.encrypted && content.is_empty() => return Ok(()),
            Some(content) if !has_predictor(dict) => content,
            _ if resolved.is_none() => match self.as_hayro_decodes(stream) {
                Some(content) => content,
                None => return Ok(()),
            },
            _ => {
                return Err(ExtensionError::Budget(
                    "an object stream of the PDF names its /Length by reference and cannot be \
                     measured"
                        .into(),
                ));
            }
        };
        self.decoded_objects(dict, content)
    }

    fn decoded_objects(&mut self, dict: &Dict<'_>, content: Vec<u8>) -> Result<(), ExtensionError> {
        let text = u32::try_from(self.texts.len() + 1).unwrap_or(u32::MAX);
        self.names(&content, text)?;
        self.list(dict, &content, text)?;
        self.texts.push(content);
        Ok(())
    }

    fn encrypted_object_streams(&mut self) -> Result<(), ExtensionError> {
        let ciphertexts = std::mem::take(&mut self.ciphertexts);
        if ciphertexts.is_empty() {
            return Ok(());
        }
        let encryptions = self.encryptions()?;
        if encryptions.is_empty() {
            return Ok(());
        }
        let mut documents = Vec::from([DecryptedDocument::default()]);
        for ciphertext in &ciphertexts {
            for (number, generation) in self.numbers_of(&ciphertext.stream)? {
                self.read(ciphertext.data.len())?;
                let dict = &self.file[ciphertext.stream.dict_at..ciphertext.stream.dict_end];
                let last = documents.last_mut().expect("there is one");
                if !last.add(number, generation, dict, ciphertext.data) {
                    let mut next = DecryptedDocument::default();
                    next.add(number, generation, dict, ciphertext.data);
                    documents.push(next);
                }
            }
            if documents.len() * encryptions.len() > MAX_DECRYPTED_DOCUMENTS {
                return Err(ExtensionError::Budget(
                    "the encrypted PDF holds too many object streams of the same number".into(),
                ));
            }
        }
        for document in &documents {
            for encryption in &encryptions {
                self.decrypted(document, encryption)?;
            }
        }
        Ok(())
    }

    fn decrypted(
        &mut self,
        document: &DecryptedDocument,
        encryption: &Encryption<'_>,
    ) -> Result<(), ExtensionError> {
        let pdf = match Pdf::new(document.encrypted_by(encryption)) {
            Ok(pdf) => pdf,
            Err(LoadPdfError::Decryption(_)) => return Ok(()),
            Err(LoadPdfError::Invalid) => return Err(unknown_ciphertext()),
        };
        for placed in &document.placed {
            let stream = pdf
                .xref()
                .get::<Stream<'_>>(placed.id)
                .filter(|stream| stream.dict().get::<usize>(b"Length") == Some(placed.length))
                .ok_or_else(unknown_ciphertext)?;
            let dict = stream.dict();
            let content = match self.measure(dict, &stream.raw_data(), false)? {
                Some(content) if !has_predictor(dict) => content,
                _ => match stream.decoded_data() {
                    Ok(content) => content.into_owned(),
                    Err(_) => continue,
                },
            };
            self.decoded_objects(dict, content)?;
        }
        Ok(())
    }

    /// The numbers hayro-syntax can read an object stream under, which its key is made from.
    fn numbers_of(&self, stream: &FoundStream) -> Result<Vec<(u32, u32)>, ExtensionError> {
        let object = stream.object.ok_or_else(unknown_ciphertext)?;
        let numbers = numbers_before(self.file, object.keyword).ok_or_else(unknown_ciphertext)?;
        let digits = before_digits(self.file, before_space(self.file, object.keyword));
        let (generation, _) = integer_at(self.file, digits).ok_or_else(unknown_ciphertext)?;
        let whole = numbers.len().saturating_sub(1);
        Ok(numbers
            .into_iter()
            .enumerate()
            .filter(|(index, number)| *index == whole || self.stream_holders.contains(number))
            .map(|(_, number)| (number, generation))
            .collect())
    }

    /// What every dictionary hayro-syntax can take for the trailer says of the encryption.
    fn encryptions(&mut self) -> Result<Vec<Encryption<'a>>, ExtensionError> {
        let file = self.file;
        let read_before = std::mem::take(&mut self.read);
        let mut found = HashSet::new();
        for at in memmem::find_iter(file, b"<<") {
            let Some(end) = self.compound(file, at)?.end else {
                continue;
            };
            if !contains_name(&file[at..end], b"Encrypt") {
                continue;
            }
            self.read(end - at)?;
            let Some(dict) = self.dict(at, end) else {
                continue;
            };
            if !dict.contains_key(b"Root") {
                continue;
            }
            let id = match dict.get_raw::<Object<'_>>(b"ID") {
                Some(id) if refers(&id) => return Err(unknown_ciphertext()),
                Some(MaybeRef::NotRef(Object::Array(id))) => id
                    .flex_iter()
                    .next::<PdfString<'_>>()
                    .map(|id| id.as_bytes().to_vec()),
                _ => None,
            };
            for dict in self.encryption_dicts(&dict)? {
                found.insert(Encryption {
                    dict,
                    id: id.clone().unwrap_or_default(),
                });
                if found.len() > MAX_ENCRYPTIONS {
                    return Err(ExtensionError::Budget(format!(
                        "the PDF is encrypted in more than {MAX_ENCRYPTIONS} ways"
                    )));
                }
            }
        }
        self.read = read_before;
        Ok(found.into_iter().collect())
    }

    fn encryption_dicts(&mut self, trailer: &Dict<'a>) -> Result<Vec<&'a [u8]>, ExtensionError> {
        const REQUIRED: [&[u8]; 6] = [b"Filter", b"V", b"R", b"O", b"U", b"P"];
        let reference = match trailer.get_raw::<Object<'_>>(b"Encrypt") {
            Some(MaybeRef::NotRef(Object::Dict(dict))) => {
                return if refers(&MaybeRef::NotRef(Object::Dict(dict.clone()))) {
                    Err(unknown_ciphertext())
                } else {
                    Ok(vec![dict.data()])
                };
            }
            Some(MaybeRef::Ref(reference)) => reference,
            _ => return Ok(Vec::new()),
        };
        let mut dicts = Vec::new();
        for index in 0..self.objects.len() {
            let object = self.objects[index];
            if !self.file[object.content..].starts_with(b"<<")
                || !self.is_numbered(object, |id| id == reference.obj_number)
            {
                continue;
            }
            if let Some(end) = self.compound(self.file, object.content)?.end
                && let Some(dict) = self.dict(object.content, end)
                && REQUIRED.iter().all(|key| dict.contains_key(key))
            {
                if refers(&MaybeRef::NotRef(Object::Dict(dict))) {
                    return Err(unknown_ciphertext());
                }
                dicts.push(&self.file[object.content..end]);
            }
        }
        if dicts.is_empty() {
            return Err(unknown_ciphertext());
        }
        Ok(dicts)
    }

    fn list(&mut self, dict: &Dict<'_>, content: &[u8], text: u32) -> Result<(), ExtensionError> {
        let count = dict.get::<usize>(b"N").unwrap_or(0);
        let first = dict.get::<usize>(b"First").unwrap_or(0);
        let mut at = 0;
        for _ in 0..count {
            let Some((number, after)) = integer_at(content, at) else {
                break;
            };
            let Some((offset, after)) = integer_at(content, after) else {
                break;
            };
            self.add_listed(1)?;
            self.add_decoded(LISTED_OBJECT_BYTES)?;
            at = after;
            let start = first.saturating_add(offset as usize);
            let member = after_space(content, start);
            self.read(member - start)?;
            self.definitions.push(Definition {
                number,
                place: place(text, member),
            });
            if content.get(member) == Some(&b'[') {
                let items = self.compound(content, member)?.own_kids;
                let listed = self.listed_arrays.entry(number).or_default();
                *listed = items.max(*listed);
            }
        }
        Ok(())
    }

    fn measure(
        &mut self,
        dict: &Dict<'_>,
        data: &[u8],
        ciphertext: bool,
    ) -> Result<Option<Vec<u8>>, ExtensionError> {
        let left = MAX_TABLE_BYTES - self.decoded;
        match decode_data(dict, data.into(), left, true) {
            Ok(Decoded::Bytes(bytes)) => {
                self.add_decoded(bytes.len() as u64)?;
                Ok(Some(bytes))
            }
            Ok(Decoded::Length(length)) => {
                self.add_decoded(length)?;
                Ok(Some(Vec::new()))
            }
            Ok(Decoded::Image { .. }) | Err(ExtensionError::Unsupported(_)) => Ok(Some(Vec::new())),
            Err(ExtensionError::Budget(_)) => Err(too_large()),
            Err(_) if ciphertext => Ok(Some(Vec::new())),
            Err(damaged) => {
                let most = (data.len() as u64).saturating_mul(MAX_DEFLATE_RATIO);
                if most > left {
                    return Err(damaged);
                }
                self.add_decoded(most)?;
                Ok(None)
            }
        }
    }

    fn as_hayro_decodes(&self, stream: &FoundStream) -> Option<Vec<u8>> {
        Reader::new(&self.file[stream.dict_at..])
            .read::<Stream<'_>>(&ReaderContext::dummy())?
            .decoded_data()
            .ok()
            .map(std::borrow::Cow::into_owned)
    }

    /// The data hayro-syntax reads without a table to look references up in.
    fn unresolved_data(
        &mut self,
        dict: &Dict<'_>,
        stream: &FoundStream,
    ) -> Result<Option<&'a [u8]>, ExtensionError> {
        let length = dict.get::<u32>(b"Length");
        let direct = length.and_then(|length| self.data_of_length(stream, u64::from(length)));
        if let Some(data) = direct {
            self.read(data.len())?;
            return Ok(Some(data));
        }
        let rest = &self.file[stream.data_at..];
        let end = memmem::find(rest, b"endstream");
        self.read(end.unwrap_or(rest.len()))?;
        Ok(end.map(|end| &rest[..end]))
    }

    fn data_of_length(&self, stream: &FoundStream, length: u64) -> Option<&'a [u8]> {
        let rest = &self.file[stream.data_at..];
        let length = usize::try_from(length).ok()?;
        let data = rest.get(..length)?;
        let after = after_white_space(rest, length);
        rest[after..].starts_with(b"endstream").then_some(data)
    }

    fn longest_data_by_reference(
        &mut self,
        stream: &FoundStream,
        number: u32,
    ) -> Result<Option<&'a [u8]>, ExtensionError> {
        if self.integers.is_none() {
            let mut integers = HashMap::<u32, Vec<u64>>::new();
            for object in &self.objects {
                let Some((value, _)) = integer_at(self.file, object.content) else {
                    continue;
                };
                for number in numbers_before(self.file, object.keyword).unwrap_or_default() {
                    integers.entry(number).or_default().push(u64::from(value));
                }
            }
            self.integers = Some(integers);
        }
        let lengths = self
            .integers
            .as_ref()
            .and_then(|integers| integers.get(&number))
            .cloned();
        let Some(lengths) = lengths else {
            return Err(ExtensionError::Budget(
                "an object stream of the PDF names a /Length that is not an object of the file, \
                 so its size is not known"
                    .into(),
            ));
        };
        self.read(lengths.len())?;
        let data = lengths
            .into_iter()
            .filter_map(|length| self.data_of_length(stream, length))
            .max_by_key(|data| data.len());
        self.read(data.map_or(0, <[u8]>::len))?;
        Ok(data)
    }

    /// Counts the names that make hayro-syntax build pages, wherever they stand: an offset can
    /// point into a string or a comment.
    fn names(&mut self, data: &[u8], text: u32) -> Result<(), ExtensionError> {
        for at in memchr_iter(b'/', data) {
            if !matches!(data.get(at + 1), Some(b'K' | b'C' | b'E' | b'P' | b'#')) {
                continue;
            }
            let (name, after) = name_at(data, at + 1);
            match name.as_slice() {
                b"Encrypt" => self.encrypted = true,
                b"Contents" => {
                    self.content_holders += 1;
                    if self.content_holders > MAX_CONTENT_HOLDERS {
                        return Err(ExtensionError::Budget(format!(
                            "more than {MAX_CONTENT_HOLDERS} dictionaries of the PDF hold contents"
                        )));
                    }
                    self.contents.push(place(text, at));
                }
                b"Pages" => {
                    let tree = Reader::new_with(data, after_space(data, after))
                        .read_without_context::<ObjRef>();
                    self.trees.extend(tree.map(|tree| tree.obj_number));
                }
                b"Kids" => {
                    let value = after_space(data, after);
                    if data.get(value) == Some(&b'[') {
                        let kids = self.compound(data, value)?.own_kids;
                        self.add_kids(kids)?;
                    } else if let Some((number, _)) = integer_at(data, value) {
                        self.kid_arrays.insert(number);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn indirect_kids(&mut self) -> Result<(), ExtensionError> {
        if self.kid_arrays.is_empty() {
            return Ok(());
        }
        let file = self.file;
        for index in 0..self.objects.len() {
            let object = self.objects[index];
            if file.get(object.content) == Some(&b'[')
                && self.is_numbered(object, |id| self.kid_arrays.contains(&id))
            {
                let kids = self.compound(file, object.content)?.own_kids;
                self.add_kids(kids)?;
            }
        }
        for number in std::mem::take(&mut self.kid_arrays) {
            let kids = self.listed_arrays.get(&number).copied().unwrap_or(0);
            self.add_kids(kids)?;
        }
        Ok(())
    }
}

struct Placed {
    id: ObjectIdentifier,
    at: usize,
    length: usize,
}

/// Object streams of an encrypted document in a document of their own, which hayro-syntax opens
/// without decoding them.
struct DecryptedDocument {
    bytes: Vec<u8>,
    placed: Vec<Placed>,
    taken: HashMap<(u32, u32), u32>,
}

impl Default for DecryptedDocument {
    fn default() -> Self {
        Self {
            bytes: b"%PDF-1.7\n".to_vec(),
            placed: Vec::new(),
            taken: HashMap::new(),
        }
    }
}

impl DecryptedDocument {
    /// PDF 32000-1:2008 7.6.2, algorithm 1: the key of an object is made from the lower three
    /// bytes of its number and the lower two of its generation.
    const NUMBER_BITS: u32 = 24;
    const GENERATION_BITS: u32 = 16;
    const COPIES: u32 = 126;

    const fn catalog() -> u32 {
        Self::COPIES << Self::NUMBER_BITS
    }

    fn add(&mut self, number: u32, generation: u32, dict: &[u8], data: &[u8]) -> bool {
        if self.bytes.len() + dict.len() + data.len() > DECRYPTED_DOCUMENT_BYTES
            && !self.placed.is_empty()
        {
            return false;
        }
        let number = number & ((1 << Self::NUMBER_BITS) - 1);
        let generation = generation & ((1 << Self::GENERATION_BITS) - 1);
        let copy = self.taken.entry((number, generation)).or_default();
        if *copy == Self::COPIES {
            return false;
        }
        let number = number | *copy << Self::NUMBER_BITS;
        *copy += 1;
        self.placed.push(Placed {
            id: ObjectIdentifier::new(number, i32::try_from(generation).unwrap_or(0)),
            at: self.bytes.len(),
            length: data.len(),
        });
        let entries = dict.strip_suffix(b">>").unwrap_or(dict);
        for part in [
            format!("{number} {generation} obj\n").as_bytes(),
            entries,
            format!(" /Length {} >>\nstream\n", data.len()).as_bytes(),
            data,
            b"\nendstream\nendobj\n",
        ] {
            self.bytes.extend_from_slice(part);
        }
        true
    }

    fn encrypted_by(&self, encryption: &Encryption<'_>) -> Vec<u8> {
        let catalog = Self::catalog();
        let pages = catalog + 1;
        let mut out = self.bytes.clone();
        let mut table = String::from("xref\n");
        let mut entry = |number: u32, generation: i32, at: usize| {
            let _ = write!(table, "{number} 1\n{at:010} {generation:05} n \n");
        };
        for placed in &self.placed {
            entry(placed.id.obj_number, placed.id.gen_number, placed.at);
        }
        entry(catalog, 0, out.len());
        out.extend_from_slice(
            format!("{catalog} 0 obj\n<< /Type /Catalog /Pages {pages} 0 R >>\nendobj\n")
                .as_bytes(),
        );
        entry(pages, 0, out.len());
        out.extend_from_slice(
            format!(
                "{pages} 0 obj\n<< /Type /Pages /Count 1 /Kids [<< /Type /Page >>] >>\nendobj\n"
            )
            .as_bytes(),
        );
        let start = out.len();
        out.extend_from_slice(table.as_bytes());
        out.extend_from_slice(format!("trailer\n<< /Root {catalog} 0 R /ID [<").as_bytes());
        for byte in &encryption.id {
            out.extend_from_slice(format!("{byte:02x}").as_bytes());
        }
        out.extend_from_slice(b">] /Encrypt ");
        out.extend_from_slice(encryption.dict);
        out.extend_from_slice(format!(" >>\nstartxref\n{start}\n%%EOF\n").as_bytes());
        out
    }
}

fn unknown_ciphertext() -> ExtensionError {
    ExtensionError::Budget(
        "an object stream of the encrypted PDF cannot be decrypted before the document is loaded, \
         so its size is not known"
            .into(),
    )
}

fn contains_name(data: &[u8], name: &[u8]) -> bool {
    memchr_iter(b'/', data).any(|at| name_at(data, at + 1).0 == name)
}

pub(super) fn too_many_pages() -> ExtensionError {
    ExtensionError::Budget(format!(
        "the PDF's page trees list more than {MAX_KIDS} pages"
    ))
}

fn too_large() -> ExtensionError {
    ExtensionError::Budget(format!(
        "the PDF's object tables decode to more than {MAX_TABLE_BYTES} bytes"
    ))
}

fn refers(value: &MaybeRef<Object<'_>>) -> bool {
    match value {
        MaybeRef::Ref(_) => true,
        MaybeRef::NotRef(Object::Array(items)) => items.raw_iter().any(|item| refers(&item)),
        MaybeRef::NotRef(Object::Dict(dict)) => dict.entries().any(|(_, item)| refers(&item)),
        MaybeRef::NotRef(_) => false,
    }
}

fn has_predictor(dict: &Dict<'_>) -> bool {
    let predicts = |params: &Dict<'_>| {
        params
            .get::<i64>(b"Predictor")
            .is_some_and(|kind| kind != 1)
    };
    [b"DP".as_slice(), b"DecodeParms"]
        .iter()
        .any(|key| match dict.get::<Object<'_>>(key) {
            Some(Object::Dict(params)) => predicts(&params),
            Some(Object::Array(list)) => list
                .iter::<Object<'_>>()
                .filter_map(Object::into_dict)
                .any(|params| predicts(&params)),
            _ => false,
        })
}

pub(super) struct Compound {
    pub(super) end: Option<usize>,
    own_kids: u64,
    pub(super) names: u64,
    pub(super) read: usize,
}

/// Finds the end of the array or dictionary at `at` as hayro-syntax's `skip` does.
pub(super) fn compound(data: &[u8], at: usize) -> Compound {
    let mut open: Vec<u8> = Vec::new();
    let mut items = 0;
    let mut names = 0;
    let mut next = at;
    let end = loop {
        let Some(&byte) = data.get(next) else {
            break None;
        };
        let pair = data.get(next + 1) == Some(&byte);
        let in_the_array = open == *b"[";
        match byte {
            b'<' if pair => {
                items += u64::from(in_the_array);
                open.push(b'<');
                next += 2;
            }
            b'<' => {
                let digits = data[next + 1..]
                    .iter()
                    .take_while(|byte| byte.is_ascii_hexdigit() || is_space(**byte))
                    .count();
                next += 1 + digits;
                if data.get(next) != Some(&b'>') {
                    break None;
                }
                next += 1;
            }
            b'>' if pair && open.last() == Some(&b'<') => {
                open.pop();
                next += 2;
            }
            b'[' => {
                open.push(b'[');
                next += 1;
            }
            b']' if open.last() == Some(&b'[') => {
                open.pop();
                next += 1;
            }
            b'(' => match literal_end(data, next) {
                Ok(end) => next = end,
                Err(end) => {
                    next = end;
                    break None;
                }
            },
            b'%' => next = comment_end(data, next),
            b'>' | b']' | b')' | b'{' | b'}' => break None,
            b'/' => {
                names += 1;
                next += 1;
            }
            _ if is_space(byte) => next += 1,
            _ => {
                let token = regular(&data[next..]);
                // A reference may end right before the next one: `1 0 R2 0 R`.
                if in_the_array {
                    items += memchr_iter(b'R', token).count() as u64;
                }
                next += token.len();
            }
        }
        if open.is_empty() {
            break Some(next);
        }
        if open.len() > MAX_NESTING {
            break None;
        }
    };
    Compound {
        end,
        own_kids: items,
        names,
        read: next - at,
    }
}

fn literal_end(data: &[u8], at: usize) -> Result<usize, usize> {
    let mut depth = 0_usize;
    let mut next = at;
    while let Some(&byte) = data.get(next) {
        next += 1;
        match byte {
            b'\\' => next += 1,
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Ok(next);
        }
    }
    Err(data.len())
}

fn comment_end(data: &[u8], at: usize) -> usize {
    memchr2(b'\n', b'\r', &data[at..]).map_or(data.len(), |length| at + length)
}

const fn is_space(byte: u8) -> bool {
    matches!(byte, 0 | b'\t' | b'\n' | 0x0c | b'\r' | b' ')
}

pub(super) fn regular(data: &[u8]) -> &[u8] {
    let end = data.iter().position(|byte| {
        is_space(*byte)
            || matches!(
                byte,
                b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
            )
    });
    &data[..end.unwrap_or(data.len())]
}

fn after_white_space(data: &[u8], at: usize) -> usize {
    let rest = data.get(at..).unwrap_or_default();
    at + rest.iter().take_while(|byte| is_space(**byte)).count()
}

fn after_space(data: &[u8], at: usize) -> usize {
    let mut next = after_white_space(data, at);
    while data.get(next) == Some(&b'%') {
        next = after_white_space(data, comment_end(data, next));
    }
    next
}

fn stream_data_after(data: &[u8], at: usize) -> Option<usize> {
    let rest = data.get(at..)?.strip_prefix(b"stream")?;
    let line = match rest {
        [b'\r', b'\n', ..] => 2,
        [b'\r' | b'\n', ..] => 1,
        _ => return None,
    };
    Some(at + 6 + line)
}

fn integer_at(data: &[u8], at: usize) -> Option<(u32, usize)> {
    let mut reader = Reader::new_with(data, after_space(data, at));
    let value = reader.read_without_context::<u32>()?;
    Some((value, reader.offset()))
}

fn name_at(data: &[u8], at: usize) -> (Vec<u8>, usize) {
    const LONGEST: usize = 3 * b"Contents".len();
    let raw = regular(&data[at..]);
    let after = at + raw.len();
    let mut name = Vec::new();
    let mut rest = &raw[..raw.len().min(LONGEST + 1)];
    while let Some((&byte, tail)) = rest.split_first() {
        let digit = |at: usize| char::from(*tail.get(at)?).to_digit(16);
        if byte == b'#'
            && let Some((high, low)) = digit(0).zip(digit(1))
        {
            name.extend(u8::try_from(high * 16 + low));
            rest = &tail[2..];
        } else {
            name.push(byte);
            rest = tail;
        }
    }
    (name, after)
}

/// The numbers an offset can make hayro-syntax read before the `obj` at `keyword`, or `None` when
/// they are not written as plain digits.
fn numbers_before(data: &[u8], keyword: usize) -> Option<Vec<u32>> {
    let generation = before_digits(data, before_space(data, keyword));
    let end = before_space(data, generation);
    let start = before_digits(data, end);
    let plain = end < generation
        && start < end
        && !start
            .checked_sub(1)
            .is_some_and(|sign| matches!(data[sign], b'+' | b'-' | b'.'));
    plain.then(|| {
        (start..end)
            .rev()
            .take(10)
            .filter_map(|from| std::str::from_utf8(&data[from..end]).ok()?.parse().ok())
            .collect()
    })
}

/// The bytes `Number` of hayro-syntax 0.9.0 reads.
fn number_end(data: &[u8], at: usize) -> usize {
    let number = data
        .get(at..)
        .unwrap_or_default()
        .iter()
        .take_while(|byte| matches!(byte, b'0'..=b'9' | b'+' | b'-' | b'.'));
    at + number.count()
}

fn place(text: u32, at: usize) -> Place {
    Place {
        text,
        at: u32::try_from(at).unwrap_or(u32::MAX),
    }
}

fn before_space(data: &[u8], end: usize) -> usize {
    before(data, end, is_space)
}

fn before_digits(data: &[u8], end: usize) -> usize {
    before(data, end, |byte| byte.is_ascii_digit())
}

fn before(data: &[u8], end: usize, of: fn(u8) -> bool) -> usize {
    let length = data[..end]
        .iter()
        .rev()
        .take_while(|byte| of(**byte))
        .count();
    end - length
}
