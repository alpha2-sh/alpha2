//! What an [`AudioRenderer`](super::AudioRenderer) is built from, apart from fader values.

use alpha2_model::{Animated, AudioEffect, ClipId, MasterAudio, Project, TrackAudio, TrackId};

use super::constant_value;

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
    clips: Vec<(ClipId, Vec<AudioEffect>)>,
}

impl GraphKey {
    pub(super) fn of(project: &Project) -> Self {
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
                    .map(|clip| (clip.id.clone(), clip.audio.effects.clone()))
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

fn blank(fader: &mut Animated<f32>, moving: &mut Vec<bool>) {
    moving.push(constant_value(fader).is_none());
    *fader = Animated::Constant { value: 0.0 };
}
