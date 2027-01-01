//! What compiling needs to know about the files a spec names.
//!
//! The compiler reads no files. A binding lists what a spec needs ([`requirements`]), finds
//! it out (for example with a host's `conform`), and passes it in as [`Facts`].

use std::collections::BTreeMap;

use alpha2_model::MediaFingerprint;
use alpha2_time::FrameRate;
use serde::{Deserialize, Serialize};

use crate::spec::{FileKind, MediaItem, Node, VideoSpec};

/// What the compiler knows of the files a spec names, keyed by the path the spec gives.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Facts {
    /// Media files' shapes and lengths.
    #[serde(default)]
    pub media: BTreeMap<String, MediaFacts>,
    /// Caption files' text.
    #[serde(default)]
    pub texts: BTreeMap<String, String>,
}

/// One media file's shape and length.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct MediaFacts {
    /// Displayed width of its pictures, in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// Displayed height of its pictures, in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Its video's frame rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<FrameRate>,
    /// Where it ends on its own timeline, in ticks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ticks: Option<i64>,
    /// Where its first picture or sound is on that timeline, in ticks. Absent at 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ticks: Option<i64>,
    /// Whether it has an audio stream. Required for a video that plays unmuted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_audio: Option<bool>,
}

impl MediaFacts {
    /// The facts a host's fingerprint of the file records, as `conform` reports them.
    #[must_use]
    pub fn from_fingerprint(fingerprint: &MediaFingerprint) -> Self {
        let streams = fingerprint.streams.as_ref();
        let video = streams.and_then(|streams| streams.video.as_ref());
        Self {
            width: video.map(|video| video.width),
            height: video.map(|video| video.height),
            frame_rate: video.and_then(|video| video.frame_rate),
            duration_ticks: fingerprint
                .duration_ticks
                .map(alpha2_time::MediaTime::ticks),
            start_ticks: fingerprint.start_ticks.map(alpha2_time::MediaTime::ticks),
            has_audio: Some(streams.is_some_and(|streams| streams.audio.is_some())),
        }
    }
}

/// The files a spec names.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Requirements {
    /// Media files, each once, in the order the spec first names them.
    pub media: Vec<RequiredMedia>,
    /// Caption files, each once, in that order.
    pub texts: Vec<String>,
}

/// A media file a spec names.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct RequiredMedia {
    /// The path as the spec gives it.
    pub path: String,
    /// What the compiler takes it to hold, and a host should read it as.
    pub kind: FileKind,
}

/// What a file holds by its extension: a still for image formats the host decodes, sound for
/// audio-only formats, video otherwise. Formats read by extension providers (animated GIF,
/// SVG, OpenEXR) are not guessed.
#[must_use]
pub fn kind_of_path(path: &str) -> FileKind {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let extension = name
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "tif" | "tiff" | "avif" => FileKind::Image,
        "mp3" | "m4a" | "aac" | "wav" | "flac" | "ogg" | "oga" | "opus" | "aif" | "aiff"
        | "caf" => FileKind::Audio,
        _ => FileKind::Video,
    }
}

/// The files `spec` names, for a binding to describe before compiling.
#[must_use]
pub fn requirements(spec: &VideoSpec) -> Requirements {
    let mut found = Requirements::default();
    let nodes = std::iter::once(&spec.body)
        .chain(&spec.overlays)
        .chain(&spec.audio);
    for node in nodes {
        walk(node, &mut found);
    }
    found
}

/// Lists `path` once. A file first named as sound and later as a picture is listed as the
/// picture, whose facts serve both uses; any other second kind keeps the first.
fn add_media(found: &mut Requirements, path: &str, kind: Option<FileKind>) {
    let kind = kind.unwrap_or_else(|| kind_of_path(path));
    match found.media.iter_mut().find(|media| media.path == path) {
        Some(listed) => {
            if listed.kind == FileKind::Audio && kind != FileKind::Audio {
                listed.kind = kind;
            }
        }
        None => found.media.push(RequiredMedia {
            path: path.to_owned(),
            kind,
        }),
    }
}

fn add_item(found: &mut Requirements, item: &MediaItem) {
    match item {
        MediaItem::Path(path) => add_media(found, path, None),
        MediaItem::Node(node) => walk(node, found),
    }
}

fn walk_effects(effects: &[crate::spec::EffectUse], found: &mut Requirements) {
    for effect in effects {
        let Some(spec) = alpha2_model::builtin_effect(&crate::lower::effect_id(&effect.effect))
        else {
            continue;
        };
        for input in spec
            .inputs
            .iter()
            .filter_map(|name| effect.params.get(name))
        {
            if let Ok(node) = serde_json::from_value::<Node>(input.clone()) {
                walk(&node, found);
            }
        }
    }
}

fn walk(node: &Node, found: &mut Requirements) {
    match node {
        Node::Sequence(sequence) => sequence
            .children
            .iter()
            .for_each(|child| walk(child, found)),
        Node::Stack(stack) => stack.children.iter().for_each(|child| walk(child, found)),
        Node::Matte(matte) => {
            walk(&matte.content, found);
            walk(&matte.by, found);
        }
        Node::Mask(mask) => walk(&mask.content, found),
        Node::Box(node) => node
            .children
            .iter()
            .for_each(|child| walk(child.node(), found)),
        Node::Group(group) => {
            group.children.iter().for_each(|child| walk(child, found));
            walk_effects(&group.effects, found);
        }
        Node::Adjustment(adjustment) => walk_effects(&adjustment.effects, found),
        Node::Grid(grid) => grid.children.iter().for_each(|child| walk(child, found)),
        Node::Media(media) => add_media(found, &media.path, media.kind),
        Node::Audio(audio) => add_media(found, &audio.path, Some(FileKind::Audio)),
        Node::MusicBed(music) => add_media(found, &music.path, Some(FileKind::Audio)),
        Node::Captions(captions) => {
            if let Some(file) = &captions.file
                && !found.texts.contains(file)
            {
                found.texts.push(file.clone());
            }
        }
        Node::Slideshow(slideshow) => {
            slideshow
                .items
                .iter()
                .for_each(|item| add_item(found, item));
            if let Some(path) = &slideshow.fit_to {
                add_media(found, path, Some(FileKind::Audio));
            }
        }
        Node::CaptionedVideo(captioned) => {
            add_item(found, &captioned.video);
            walk(&Node::Captions((*captioned.captions).clone()), found);
        }
        Node::Layout(layout) => layout.inputs.values().for_each(|input| walk(input, found)),
        Node::Text(_)
        | Node::Shape(_)
        | Node::Color(_)
        | Node::Generator(_)
        | Node::Raw(_)
        | Node::Counter(_) => {}
    }
}
