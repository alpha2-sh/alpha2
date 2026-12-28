//! Ids that name nothing: the close ids of the namespace, and the namespace an id belongs to.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::rc::Rc;

use alpha2_diagnose::suggest::{self, NameList, Suggestion};
use alpha2_diagnose::write::quote;
use alpha2_diagnose::{Diagnostic, Edit, Fix, Node, Path};

use super::ids::Namespace;
use super::place::{Anchor, Locator};
use crate::{AudioNodeRef, BindingProblem, DataProblem, ModelError};

const LISTED: usize = 8;
const SEARCHED_NAMES: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Among<'a> {
    Namespace(Namespace),
    Nodes(&'a str),
    CaptionStyles(&'a str),
}

impl Among<'_> {
    const fn noun(&self) -> &'static str {
        match self {
            Self::Namespace(namespace) => namespace.noun(),
            Self::Nodes(_) => Namespace::Node.noun(),
            Self::CaptionStyles(_) => "caption style",
        }
    }
}

fn wanted<'a>(
    error: &'a ModelError,
    path: &Path,
    locator: &Locator<'_>,
) -> Option<(Among<'a>, String)> {
    use ModelError as E;
    let namespace = |namespace, id: &str| Some((Among::Namespace(namespace), id.to_owned()));
    match error {
        E::InvalidNodeSource { source, .. }
            if locator
                .index()
                .paths(Namespace::Source, source.as_str())
                .is_empty() =>
        {
            namespace(Namespace::Source, source.as_str())
        }
        E::UnknownClipSource { source, .. }
        | E::InvalidDataSet {
            problem: DataProblem::UnknownSource(source),
            ..
        } => namespace(Namespace::Source, source.as_str()),
        E::UnknownEffectResource { resource, .. }
        | E::UnknownNodeResource { resource, .. }
        | E::UnknownSourceResource { resource, .. } => {
            namespace(Namespace::EffectResource, resource.as_str())
        }
        E::UnknownComposition { composition, .. } => {
            namespace(Namespace::Composition, composition.as_str())
        }
        E::UnknownGroupComposition { target, .. } => {
            namespace(Namespace::Composition, target.as_str())
        }
        E::UnknownNodeInput {
            composition,
            target,
            ..
        } => Some((
            Among::Nodes(composition.as_str()),
            target.as_str().to_owned(),
        )),
        E::UnknownCompositionOutput { composition, node } => {
            Some((Among::Nodes(composition.as_str()), node.as_str().to_owned()))
        }
        E::UnknownAudioBus { bus, .. } => namespace(Namespace::Bus, bus.as_str()),
        E::UnknownAudioSidechain { sidechain, .. } => match sidechain {
            AudioNodeRef::Track(track) => namespace(Namespace::Track, track.as_str()),
            AudioNodeRef::Bus(bus) => namespace(Namespace::Bus, bus.as_str()),
        },
        E::UnknownCaptionStyle { track, name, .. } => {
            Some((Among::CaptionStyles(track.as_str()), name.clone()))
        }
        E::InvalidDataBinding {
            problem: BindingProblem::UnknownData,
            ..
        } => {
            let node = locator.tree().at(path)?;
            let id = node.as_str().or_else(|| node.get("data")?.as_str())?;
            namespace(Namespace::DataSet, id)
        }
        _ => None,
    }
}

fn candidates<'a>(among: Among<'_>, locator: &'a Locator<'_>) -> Vec<&'a str> {
    let ids = |ids: &'a [String]| ids.iter().map(String::as_str).collect();
    match among {
        Among::Namespace(namespace) => ids(locator.index().ids(namespace)),
        Among::Nodes(composition) => ids(locator.index().node_ids(composition)),
        Among::CaptionStyles(track) => locator
            .anchor_path(Anchor::Track(track))
            .and_then(|path| locator.tree().at(&path.key("captions").key("styles")))
            .and_then(Node::as_map)
            .map(|entries| entries.iter().map(|entry| entry.key.as_str()).collect())
            .unwrap_or_default(),
    }
}

struct Candidates<'a> {
    names: NameList<'a>,
    listing: String,
}

struct Answer {
    help: Vec<String>,
    close: Option<String>,
}

#[derive(Default)]
pub struct Searches<'a> {
    candidates: HashMap<Among<'a>, Candidates<'a>>,
    answers: HashMap<(Among<'a>, String), Rc<Answer>>,
    searched: usize,
}

impl<'a> Searches<'a> {
    fn answer(&mut self, among: Among<'a>, id: &str, locator: &'a Locator<'_>) -> Rc<Answer> {
        let vacant = match self.answers.entry((among, id.to_owned())) {
            Entry::Occupied(known) => return Rc::clone(known.get()),
            Entry::Vacant(vacant) => vacant,
        };
        let noun = among.noun();
        let candidates = self.candidates.entry(among).or_insert_with(|| {
            let names = candidates(among, locator);
            Candidates {
                listing: if names.is_empty() {
                    format!("the document has no {noun}")
                } else {
                    format!(
                        "the {noun} ids are {}",
                        suggest::listed(names.iter().copied(), LISTED)
                    )
                },
                names: NameList::new(names),
            }
        });
        let mut help = Vec::new();
        let elsewhere = locator
            .index()
            .namespaces_of(id)
            .iter()
            .find(|&&namespace| among != Among::Namespace(namespace));
        if let Among::Nodes(composition) = among
            && let Some(other) = locator.index().composition_of(id)
        {
            help.push(format!(
                "{} is a node of the composition {}, not of {}; a composition refers only to its \
                 own nodes",
                quote(id),
                quote(other),
                quote(composition)
            ));
        } else if let Some(other) = elsewhere {
            help.push(format!(
                "{} is the id of a {}, not of a {noun}; ids of different kinds never refer to \
                 each other",
                quote(id),
                other.noun()
            ));
        }
        let mut found = candidates.names.same(id);
        if found == Suggestion::None && self.searched < SEARCHED_NAMES {
            self.searched += 1;
            found = candidates.names.closest(id);
        }
        let mut answer = Answer { help, close: None };
        answer.help.push(match found {
            Suggestion::One(close) => {
                answer.close = Some(close.to_owned());
                format!("did you mean the {noun} {}?", quote(close))
            }
            Suggestion::Several(close) => {
                format!("close {noun} ids: {}", suggest::listed(close, LISTED))
            }
            Suggestion::None => candidates.listing.clone(),
        });
        Rc::clone(vacant.insert(Rc::new(answer)))
    }
}

fn written_at(tree: &Node, path: &Path, id: &str) -> Option<Path> {
    let node = tree.at(path)?;
    if node.as_str() == Some(id) {
        return Some(path.clone());
    }
    let entries = node.as_map()?;
    entries
        .iter()
        .find(|entry| entry.value.as_str() == Some(id))
        .map(|entry| path.key(entry.key.clone()))
}

pub fn advise<'a>(
    diagnostic: &mut Diagnostic,
    error: &'a ModelError,
    locator: &'a Locator<'_>,
    searches: &mut Searches<'a>,
) {
    let Some((among, id)) = wanted(error, &diagnostic.path, locator) else {
        return;
    };
    let answer = searches.answer(among, &id, locator);
    diagnostic.help.extend(answer.help.iter().cloned());
    if let Some(close) = &answer.close
        && let Some(path) = written_at(locator.tree(), &diagnostic.path, &id)
    {
        diagnostic.fixes.push(Fix::likely(
            format!("name the {} {}", among.noun(), quote(close)),
            vec![Edit::Replace {
                path,
                value: Node::text(close.clone()),
            }],
        ));
    }
}
