//! Replaying the settling history before a sample in blocks, ahead of rendering from it.

use alpha2_audio::TransportState;
use alpha2_eval::AudioSpanScratch;
use alpha2_media::{AudioBlockProvider, SourceId};

use crate::{EngineError, EngineProject};

use super::curve_read::stretched_runs;
use super::stretch_read::Part;
use super::{AudioNeed, AudioRenderer, Stages};

/// How far a replay started by [`AudioRenderer::begin_settling`], or a search started by
/// [`AudioRenderer::begin_searching`], has got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioSettling {
    target: i64,
    position: i64,
    searches: bool,
    replays: bool,
}

impl AudioSettling {
    /// The project sample the renderer continues from once the replay is done.
    #[must_use]
    pub const fn target(&self) -> i64 {
        self.target
    }

    /// The project sample the next step starts at; negative while a lookahead reaches before the
    /// timeline.
    #[must_use]
    pub const fn position(&self) -> i64 {
        self.position
    }

    /// Whether nothing is left to replay.
    #[must_use]
    pub const fn is_done(&self) -> bool {
        self.position >= self.target && !self.searches
    }
}

impl AudioRenderer {
    /// Resets the renderer and starts the replay that [`Self::render`] would run before a block at
    /// `target`. Once [`Self::step_settling`] has finished it, a render at `target` mixes the same
    /// samples without a replay.
    ///
    /// The steps also search the clips that keep or shift their pitch, a part at a time, so
    /// neither they nor that render read as much at once as a render that starts there.
    ///
    /// # Errors
    /// Returns [`EngineError::InvalidAudioConfiguration`] for a negative `target` or one that does
    /// not fit in ticks, and an evaluation error for the first block's span. Leaves the renderer as
    /// it was then.
    pub fn begin_settling(
        &mut self,
        snapshot: &EngineProject,
        target: i64,
    ) -> Result<AudioSettling, EngineError> {
        self.check_block(target, 1)?;
        let mut settling = AudioSettling {
            target,
            position: self.preroll_start(target)?,
            searches: false,
            replays: true,
        };
        settling.searches = self.searches(snapshot, &settling)?;
        self.reset();
        if settling.is_done() {
            self.next_sample = Some(target);
        }
        Ok(settling)
    }

    /// Starts only the search of [`Self::begin_settling`], for a renderer that goes on at `start`
    /// after [`Self::follow`] or [`Self::restore`] gave it clips it has not searched. Nothing is
    /// left to do when it has searched them already or does not go on there.
    ///
    /// # Errors
    /// As [`Self::begin_settling`].
    pub fn begin_searching(
        &self,
        snapshot: &EngineProject,
        start: i64,
    ) -> Result<AudioSettling, EngineError> {
        self.check_block(start, 1)?;
        let mut settling = AudioSettling {
            target: start,
            position: start,
            searches: false,
            replays: false,
        };
        settling.searches =
            self.continues_at(start).is_some() && self.searches(snapshot, &settling)?;
        Ok(settling)
    }

    /// The source intervals the next [`Self::step_settling`] reads: at most one block's, as
    /// [`Self::audio_needs`] gives them. Empty once the replay is done.
    ///
    /// # Errors
    /// An evaluation error when the snapshot cannot be evaluated over the block's span.
    pub fn settling_needs(
        &self,
        snapshot: &EngineProject,
        settling: &AudioSettling,
    ) -> Result<Vec<AudioNeed>, EngineError> {
        let mut needs = Vec::new();
        if !settling.is_done() {
            let part = if settling.searches {
                Part::NextSearch
            } else {
                Part::Render
            };
            self.settling_block_needs(snapshot, settling, part, &mut needs)?;
        }
        Ok(needs)
    }

    /// Takes the next step, a search or a replayed block of at most [`Self::max_block`] samples,
    /// and returns the sources it needed that `provider` lacks. Does nothing once the replay is
    /// done.
    ///
    /// # Errors
    /// Returns [`EngineError::InvalidAudioConfiguration`] when the renderer rendered since
    /// [`Self::begin_settling`] or was reset since [`Self::begin_searching`], and an evaluation
    /// error for the block's span. The replay cannot go on after an error; a render then replays
    /// the history itself.
    pub fn step_settling(
        &mut self,
        snapshot: &EngineProject,
        settling: &mut AudioSettling,
        provider: &dyn AudioBlockProvider,
        transport: TransportState,
    ) -> Result<Vec<SourceId>, EngineError> {
        let mut missing_sources = Vec::new();
        if settling.is_done() {
            return Ok(missing_sources);
        }
        if self.next_sample.is_some() == settling.replays {
            return Err(EngineError::InvalidAudioConfiguration);
        }
        if settling.searches {
            self.search_block(snapshot, settling, provider, &mut missing_sources)?;
        } else {
            let (frames, replay_target) = self.settling_block(settling);
            self.mix_block(
                snapshot,
                settling.position,
                frames,
                provider,
                transport,
                replay_target,
                &mut missing_sources,
            )?;
            settling.position += i64::try_from(frames).unwrap_or(i64::MAX);
        }
        settling.searches = missing_sources.is_empty() && self.searches(snapshot, settling)?;
        if settling.replays && settling.is_done() {
            self.next_sample = Some(settling.target);
        }
        Ok(missing_sources)
    }

    fn settling_block(&self, settling: &AudioSettling) -> (usize, Option<i64>) {
        if settling.position < settling.target {
            let frames = self.replay_frames(settling.position, settling.target);
            (frames, Some(settling.target))
        } else {
            (1, None)
        }
    }

    fn settling_block_needs(
        &self,
        snapshot: &EngineProject,
        settling: &AudioSettling,
        part: Part,
        needs: &mut Vec<AudioNeed>,
    ) -> Result<bool, EngineError> {
        let (frames, replay_target) = self.settling_block(settling);
        self.block_needs(
            snapshot,
            (self.stretches.searched(), part),
            settling.position,
            frames,
            replay_target,
            &mut AudioSpanScratch::default(),
            needs,
        )
    }

    fn searches(
        &self,
        snapshot: &EngineProject,
        settling: &AudioSettling,
    ) -> Result<bool, EngineError> {
        self.settling_block_needs(snapshot, settling, Part::NextSearch, &mut Vec::new())
    }

    fn search_block(
        &mut self,
        snapshot: &EngineProject,
        settling: &AudioSettling,
        provider: &dyn AudioBlockProvider,
        missing_sources: &mut Vec<SourceId>,
    ) -> Result<(), EngineError> {
        let (frames, target) = self.settling_block(settling);
        let start = settling.position;
        let frames_i64 = i64::try_from(frames).map_err(|_| EngineError::OutOfRange)?;
        let stages = Stages {
            target,
            block_end: start + frames_i64,
            lookahead: self.lookahead,
        };
        let mut scratch = AudioSpanScratch::default();
        let described = snapshot
            .evaluate_audio_in(self.block_span(start, frames_i64)?, &mut scratch)
            .map_err(EngineError::Evaluate)?;
        let rate = self.sample_rate;
        for clip in described.iter() {
            let Some(read) = self.clip_read(&clip, start, frames, stages) else {
                continue;
            };
            let mut complete = true;
            stretched_runs(
                snapshot,
                &clip,
                read.first,
                read.window.content,
                rate,
                |run, from, length| {
                    complete &= self.search_stretched(&clip, run, from, length, provider);
                },
            );
            if !complete && !missing_sources.contains(clip.source_id) {
                missing_sources.push(clip.source_id.clone());
            }
        }
        Ok(())
    }
}
