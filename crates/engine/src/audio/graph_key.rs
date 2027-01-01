//! What an [`AudioRenderer`](super::AudioRenderer) is built from, apart from fader values.

use alpha2_model::{Animated, AudioEffect, ClipId, MasterAudio, TrackAudio, TrackId};

use super::chain::running_effects;
use super::constant_value;
use crate::EngineProject;

#[derive(PartialEq)]
pub(super) struct GraphKey {
    sample_rate: u32,
    master: MasterAudio,
    tracks: Vec<TrackKey>,
    moving: Vec<bool>,
}

#[derive(PartialEq)]
struct TrackKey {
    id: TrackId,
    audio: TrackAudio,
    clips: Vec<(ClipId, ClipId, Vec<AudioEffect>)>,
}

impl GraphKey {
    pub(super) fn of(snapshot: &EngineProject) -> Self {
        let project = snapshot.project();
        let mut moving = Vec::new();
        let mut master = project.audio.clone();
        blank(&mut master.gain, &mut moving);
        for bus in &mut master.buses {
            blank(&mut bus.gain, &mut moving);
            blank(&mut bus.pan, &mut moving);
        }
        let tracks = project
            .timeline
            .tracks
            .iter()
            .map(|track| {
                let mut audio = track.audio.clone();
                blank(&mut audio.gain, &mut moving);
                blank(&mut audio.pan, &mut moving);
                let clips = track
                    .clips
                    .iter()
                    .filter(|clip| !clip.audio.effects.is_empty())
                    .map(|clip| {
                        let (first, effects) = running_effects(snapshot, clip);
                        let own = if *first == clip.id { effects } else { &[] };
                        (clip.id.clone(), first.clone(), own.to_vec())
                    })
                    .collect();
                TrackKey {
                    id: track.id.clone(),
                    audio,
                    clips,
                }
            })
            .collect();
        Self {
            sample_rate: project.settings.sample_rate,
            master,
            tracks,
            moving,
        }
    }
}

impl EngineProject {
    /// Whether [`AudioRenderer::follow`](super::AudioRenderer::follow) takes a renderer built for
    /// one of the two projects over to the other.
    #[must_use]
    pub fn has_audio_graph_of(&self, other: &Self) -> bool {
        GraphKey::of(self) == GraphKey::of(other)
    }
}

fn blank(fader: &mut Animated<f32>, moving: &mut Vec<bool>) {
    moving.push(constant_value(fader).is_none());
    *fader = Animated::Constant { value: 0.0 };
}
