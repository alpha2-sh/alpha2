use alpha2_eval::{
    ActiveIndex, AudioSpan, AudioSpanDesc, AudioSpanScratch, EvalError, FrameDesc, FrameNeed,
    evaluate, evaluate_audio, evaluate_audio_in, frame_needs,
};
use alpha2_model::{Project, ValidProject};
use alpha2_time::{MediaTime, TimeRange};

/// The next [`EngineProject::generation`].
static NEXT_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// An immutable project snapshot and its reusable evaluation index.
#[derive(Clone, Debug)]
pub struct EngineProject {
    project: ValidProject,
    index: ActiveIndex,
    generation: u64,
    /// [`Project::draws_text`], read once.
    draws_text: bool,
}

impl EngineProject {
    /// Validates a project and builds its active interval index.
    ///
    /// # Errors
    /// Returns an evaluation error when the project is structurally invalid.
    pub fn new(project: Project) -> Result<Self, EvalError> {
        Self::of_valid(project.try_into().map_err(EvalError::InvalidProject)?)
    }

    /// Builds the active interval index of a validated project.
    ///
    /// # Errors
    /// As [`ActiveIndex::of_valid`].
    pub fn of_valid(project: ValidProject) -> Result<Self, EvalError> {
        Self::of_valid_after(project, None)
    }

    /// [`Self::of_valid`], sharing with `previous` what was worked out from equal content
    /// ([`ActiveIndex::of_valid_after`]). The snapshot has its own [`Self::generation`], and
    /// [`Self::set_opaque_sources`] starts empty.
    ///
    /// # Errors
    /// As [`ActiveIndex::of_valid`].
    pub fn of_valid_after(
        project: ValidProject,
        previous: Option<&Self>,
    ) -> Result<Self, EvalError> {
        let index = ActiveIndex::of_valid_after(
            &project,
            previous.map(|previous| (previous.project(), &previous.index)),
        )?;
        Ok(Self {
            draws_text: project.draws_text(),
            project,
            index,
            generation: NEXT_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        })
    }

    /// The evaluation index of [`Self::project`].
    #[must_use]
    pub const fn index(&self) -> &ActiveIndex {
        &self.index
    }

    /// Tells the snapshot which sources have only opaque pictures, by the files the host decodes,
    /// so what a clip of one covers is neither read nor drawn; replaces what it was told before.
    /// No picture changes, so the snapshot keeps its [`Self::generation`].
    pub fn set_opaque_sources(
        &mut self,
        sources: std::collections::HashMap<alpha2_media::SourceId, alpha2_eval::OpaqueSource>,
    ) {
        self.index.set_opaque_sources(sources);
    }

    /// Forgets that `source` is opaque and of a known shape, for a host whose decoded picture does
    /// not fill the canvas ([`alpha2_eval::FrameNeed::covers`]). Returns whether it was told. The
    /// snapshot keeps its [`Self::generation`].
    pub fn withdraw_opaque_source(&mut self, source: &alpha2_media::SourceId) -> bool {
        self.index.withdraw_opaque_source(source)
    }

    /// What [`Self::set_opaque_sources`] was told.
    #[must_use]
    pub const fn opaque_sources(
        &self,
    ) -> &std::collections::HashMap<alpha2_media::SourceId, alpha2_eval::OpaqueSource> {
        self.index.opaque_sources()
    }

    /// The host-supplied sources of clips in `range` whose files are worth asking for
    /// [`Self::set_opaque_sources`].
    #[must_use]
    pub fn possible_covers(
        &self,
        range: TimeRange,
    ) -> std::collections::BTreeSet<&alpha2_media::SourceId> {
        self.index.possible_covers(range)
    }

    /// Process-unique snapshot identity, shared by clones. An [`crate::Exporter`] renders only
    /// its own snapshot.
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether any frame may draw text, which the host must prepare
    /// ([`crate::TextTextures::prepare_at`]).
    #[must_use]
    pub const fn draws_text(&self) -> bool {
        self.draws_text
    }

    pub(crate) fn curve_stretches(&self, clip: &alpha2_model::ClipId) -> &[alpha2_eval::Stretch] {
        self.index.curve_stretches(&self.project, clip)
    }

    /// Evaluates a deterministic frame description.
    ///
    /// # Errors
    /// Returns an error if the immutable index and project disagree.
    pub fn evaluate(&self, time: MediaTime) -> Result<FrameDesc<'_>, EvalError> {
        evaluate(&self.project, &self.index, time)
    }

    /// The errors [`Self::evaluate`] would return in `range` because a clip's composition cannot
    /// draw ([`alpha2_eval::ActiveIndex::plan_errors`]). An export checks its range before frame 0.
    #[must_use]
    pub fn plan_errors(&self, range: alpha2_time::TimeRange) -> Vec<EvalError> {
        self.index.plan_errors(range)
    }

    /// Returns the host frames needed at a timeline timestamp.
    ///
    /// # Errors
    /// Returns an error if the immutable index and project disagree.
    pub fn frame_needs(&self, time: MediaTime) -> Result<Vec<FrameNeed>, EvalError> {
        frame_needs(&self.project, &self.index, time)
    }

    /// How much smaller than the canvas each source's picture may be stored.
    #[must_use]
    pub fn source_reductions(&self) -> &alpha2_eval::SourceReductions {
        self.index.source_reductions(&self.project)
    }

    /// Evaluates every audio clip overlapping a half-open timeline span.
    ///
    /// # Errors
    /// Returns an error if the immutable index and project disagree.
    pub fn evaluate_audio(&self, range: TimeRange) -> Result<AudioSpanDesc<'_>, EvalError> {
        evaluate_audio(&self.project, &self.index, range)
    }

    /// [`Self::evaluate_audio`] into reusable `scratch`.
    ///
    /// # Errors
    /// Returns an error if the immutable index and project disagree.
    pub fn evaluate_audio_in<'s>(
        &self,
        range: TimeRange,
        scratch: &'s mut AudioSpanScratch,
    ) -> Result<AudioSpan<'_, 's>, EvalError> {
        evaluate_audio_in(&self.project, &self.index, range, scratch)
    }

    /// The smallest interval holding everything the timeline shows, captions included
    /// ([`alpha2_model::Timeline::extent`]).
    #[must_use]
    pub fn timeline_range(&self) -> Option<TimeRange> {
        self.project.extent()
    }

    /// Every effect the project can draw, by id and version, each once. Compositions that cannot
    /// draw are reported when a frame shows them.
    #[must_use]
    pub fn effects(&self) -> Vec<(&str, u32)> {
        let mut effects = self
            .index
            .effects()
            .map(|effect| (effect.id.as_str(), effect.version))
            .collect::<Vec<_>>();
        effects.sort_unstable();
        effects.dedup();
        effects
    }

    /// Checks that `renderer` can draw every effect the project uses
    /// ([`Self::effects`]).
    ///
    /// # Errors
    /// Returns [`crate::EngineError::UnregisteredEffect`] naming the first missing one.
    pub fn check_effects(
        &self,
        renderer: &alpha2_render::Renderer,
    ) -> Result<(), crate::EngineError> {
        crate::frame::require_effects(renderer, self.effects())
    }

    /// Returns the immutable project document.
    #[must_use]
    pub fn project(&self) -> &Project {
        &self.project
    }

    /// What the project's timeline-time values read their data bindings through.
    #[must_use]
    pub fn sample_context(&self) -> alpha2_eval::SampleContext<'_> {
        self.index.sample_context(&self.project)
    }
}
