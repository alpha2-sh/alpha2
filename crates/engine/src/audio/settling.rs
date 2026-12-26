//! Replaying the settling history before a sample in blocks, ahead of rendering from it.

use alpha2_audio::TransportState;
use alpha2_eval::AudioSpanScratch;
use alpha2_media::{AudioBlockProvider, SourceId};

use crate::{EngineError, EngineProject};

use super::{AudioNeed, AudioRenderer};

/// How far a replay started by [`AudioRenderer::begin_settling`] has got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioSettling {
    target: i64,
    position: i64,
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
        self.position >= self.target
    }
}

impl AudioRenderer {
    /// Resets the renderer and starts the replay that [`Self::render`] would run before a block at
    /// `target`. Once [`Self::step_settling`] has finished it, a render at `target` mixes the same
    /// samples without a replay.
    ///
    /// # Errors
    /// Returns [`EngineError::InvalidAudioConfiguration`] for a negative `target` or one that does
    /// not fit in ticks, and leaves the renderer as it was.
    pub fn begin_settling(&mut self, target: i64) -> Result<AudioSettling, EngineError> {
        self.check_block(target, 1)?;
        self.reset();
        let settling = AudioSettling {
            target,
            position: self.preroll_start(target)?,
        };
        if settling.is_done() {
            self.next_sample = Some(target);
        }
        Ok(settling)
    }

    /// The source intervals the next [`Self::step_settling`] reads: one block's, as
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
            self.block_needs(
                snapshot,
                settling.position,
                self.replay_frames(settling.position, settling.target),
                Some(settling.target),
                &mut AudioSpanScratch::default(),
                &mut needs,
            )?;
        }
        Ok(needs)
    }

    /// Replays the next block, at most [`Self::max_block`] samples, and returns the sources it
    /// needed that `provider` lacks. Does nothing once the replay is done.
    ///
    /// # Errors
    /// Returns [`EngineError::InvalidAudioConfiguration`] when the renderer rendered since
    /// [`Self::begin_settling`], and an evaluation error for the block's span. The replay cannot go
    /// on after an error; a render then replays the history itself.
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
        if self.next_sample.is_some() {
            return Err(EngineError::InvalidAudioConfiguration);
        }
        let frames = self.replay_frames(settling.position, settling.target);
        self.mix_block(
            snapshot,
            settling.position,
            frames,
            provider,
            transport,
            Some(settling.target),
            &mut missing_sources,
        )?;
        settling.position += i64::try_from(frames).unwrap_or(i64::MAX);
        if settling.is_done() {
            self.next_sample = Some(settling.target);
        }
        Ok(missing_sources)
    }
}
