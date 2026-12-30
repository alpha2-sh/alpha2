//! Going back to a settled state without replaying the history that led to it.

use alpha2_audio::{PeakLimiter, Processor, ProcessorChain, StateBlob};
use alpha2_model::ClipId;

use super::AudioRenderer;
use super::chain::clip_processors;
use super::edge::DelayedTap;
use super::stretch_read::StretchSlots;

pub(super) trait Stage {
    fn clear(&mut self);
    fn save(&self) -> StateBlob;
    #[must_use]
    fn load(&mut self, state: &StateBlob) -> bool;
}

impl Stage for ProcessorChain {
    fn clear(&mut self) {
        self.reset();
    }

    fn save(&self) -> StateBlob {
        self.save_state()
    }

    fn load(&mut self, state: &StateBlob) -> bool {
        self.load_state(state).is_ok()
    }
}

impl Stage for DelayedTap {
    fn clear(&mut self) {
        self.reset();
    }

    fn save(&self) -> StateBlob {
        self.save_state()
    }

    fn load(&mut self, state: &StateBlob) -> bool {
        self.load_state(state).is_ok()
    }
}

impl Stage for PeakLimiter {
    fn clear(&mut self) {
        Processor::reset(self);
    }

    fn save(&self) -> StateBlob {
        self.save_state()
    }

    fn load(&mut self, state: &StateBlob) -> bool {
        self.load_state(state).is_ok()
    }
}

struct ClipState {
    clip: ClipId,
    chain: StateBlob,
    next_input: Option<i64>,
}

/// What a renderer's effects held at one project sample ([`AudioRenderer::checkpoint`]).
pub struct AudioCheckpoint {
    sample: i64,
    clips: Vec<ClipState>,
    stages: Vec<StateBlob>,
    stretches: StretchSlots,
}

impl std::fmt::Debug for AudioCheckpoint {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AudioCheckpoint")
            .field("sample", &self.sample)
            .finish_non_exhaustive()
    }
}

impl AudioCheckpoint {
    /// The project sample a restored renderer continues from.
    #[must_use]
    pub const fn sample(&self) -> i64 {
        self.sample
    }
}

impl AudioRenderer {
    /// The state of every effect where the next block continues, to go back there later with
    /// [`Self::restore`], as a loop does at its start. `None` before the first block and after a
    /// reset.
    #[must_use]
    pub fn checkpoint(&mut self) -> Option<AudioCheckpoint> {
        let sample = self.next_sample?;
        let clips = self
            .live_chains
            .iter()
            .filter_map(|&(node, position)| {
                let slot = &self.nodes[node].clips[position];
                let clip = slot.chain.as_ref()?;
                let (chain, _) = clip.chain.as_ref()?;
                Some(ClipState {
                    clip: slot.id.clone(),
                    chain: chain.save(),
                    next_input: clip.next_input,
                })
            })
            .collect();
        let stages = self.stages().map(|stage| stage.save()).collect();
        Some(AudioCheckpoint {
            sample,
            clips,
            stages,
            stretches: self.stretches.kept(),
        })
    }

    /// Puts back the state of `checkpoint`, which a renderer with the same audio graph
    /// ([`crate::EngineProject::has_audio_graph_of`]) took: the block at
    /// [`AudioCheckpoint::sample`] then mixes without a replay. Returns `false`, and leaves the
    /// renderer as after [`Self::reset`], for the checkpoint of another graph.
    pub fn restore(&mut self, checkpoint: &AudioCheckpoint) -> bool {
        self.reset();
        for (node, position) in std::mem::take(&mut self.live_chains) {
            if let Some(clip) = self.nodes[node].clips[position].chain.as_mut() {
                clip.chain = None;
            }
        }
        let restored = self.stages().count() == checkpoint.stages.len()
            && self
                .stages()
                .zip(&checkpoint.stages)
                .all(|(stage, state)| stage.load(state))
            && checkpoint.clips.iter().all(|clip| self.restore_clip(clip));
        if restored {
            self.next_sample = Some(checkpoint.sample);
            self.stretches.put(checkpoint.stretches.clone());
        } else {
            self.reset();
        }
        restored
    }

    fn restore_clip(&mut self, state: &ClipState) -> bool {
        let (layout, sample_rate, max_block) = (self.layout, self.sample_rate, self.max_block);
        let Some(&(node, position)) = self.slot_of_clip.get(&state.clip) else {
            return false;
        };
        let Some(clip) = self.nodes[node].clips[position].chain.as_mut() else {
            return false;
        };
        let (mut chain, control) = clip_processors(&clip.effects, layout, sample_rate, max_block);
        if !chain.load(&state.chain) {
            return false;
        }
        clip.chain = Some((chain, control));
        clip.next_input = state.next_input;
        self.live_chains.push((node, position));
        true
    }

    pub(super) fn stages(&mut self) -> impl Iterator<Item = &mut dyn Stage> {
        let nodes = self.nodes.iter_mut().flat_map(|node| {
            let taps = node.delayed_taps.iter_mut();
            std::iter::once(&mut node.chain as &mut dyn Stage)
                .chain(taps.map(|tap| tap as &mut dyn Stage))
        });
        nodes
            .chain(std::iter::once(&mut self.master_chain as &mut dyn Stage))
            .chain(
                self.limiter
                    .iter_mut()
                    .map(|limiter| limiter as &mut dyn Stage),
            )
    }
}
