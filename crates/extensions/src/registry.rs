//! Provider selection by probing bytes in registration order, with no fallback after a failure.
//!
//! Every provider call goes through [`contained`], so a panic in third-party parsing code fails
//! only that file. In the browser module panics abort, and `alpha2/extensions` restarts the module.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use alpha2_model::ProviderSource;
use alpha2_time::MediaTime;

use crate::api::{
    ExtensionError, FrameShape, ProbeReport, SharedResolver, VisualFrame, VisualProvider,
    VisualSource,
};
use crate::budget::FrameShare;

/// What a host opens a project's provider source from.
pub struct OpenSource<'a> {
    /// The source as the project names it.
    pub source: &'a ProviderSource,
    /// Its own bytes; `None` for an image sequence and for LaTeX.
    pub bytes: Option<Arc<[u8]>>,
    /// Supplies what it needs besides them.
    pub resolver: SharedResolver,
    /// What it may keep of the frames it decoded.
    pub share: &'a FrameShare,
    /// The one size every frame is asked at, when the host knows it: an opener need not keep the
    /// file of a still picture then.
    pub fit: Option<(u32, u32)>,
}

/// Opens provider sources for a host: the [`Registry`] in the calling thread, or a host's own that
/// opens some of them elsewhere.
pub trait SourceOpener: Send + Sync {
    /// As [`Registry::supports`].
    fn supports(&self, source: &ProviderSource) -> bool;

    /// What `bytes` are, or `None` when nothing reads them.
    fn probe(&self, bytes: &Arc<[u8]>) -> Option<Result<ProbeReport, ExtensionError>>;

    /// Opens a source.
    ///
    /// # Errors
    /// As [`Registry::open`], and [`ExtensionError::Reader`] from an opener that uses a process.
    fn open(&self, open: OpenSource<'_>) -> Result<Box<dyn VisualSource>, ExtensionError>;

    /// Whether each call for `source` ends by itself within a limit, so that a watchdog need not
    /// watch it.
    fn limits_its_calls(&self, _source: &ProviderSource) -> bool {
        false
    }
}

impl SourceOpener for Registry {
    fn supports(&self, source: &ProviderSource) -> bool {
        self.supports(source)
    }

    fn probe(&self, bytes: &Arc<[u8]>) -> Option<Result<ProbeReport, ExtensionError>> {
        self.probe(bytes)
            .map(|found| found.map(|(_, report)| report))
    }

    fn open(&self, open: OpenSource<'_>) -> Result<Box<dyn VisualSource>, ExtensionError> {
        self.open_within(open.source, open.bytes, open.resolver, open.share)
    }
}

/// The providers a host's build includes, highest priority first.
#[derive(Default)]
pub struct Registry {
    providers: Vec<Box<dyn VisualProvider>>,
}

impl Registry {
    /// Every provider this build includes, in order: SVG, PDF, animated images, Lottie, OpenEXR.
    /// Image sequences and LaTeX are opened without one.
    #[must_use]
    pub fn with_defaults() -> Self {
        #[allow(unused_mut)]
        let mut registry = Self::default();
        #[cfg(feature = "svg")]
        registry.register(Box::new(crate::SvgProvider));
        #[cfg(feature = "pdf")]
        registry.register(Box::new(crate::PdfProvider));
        #[cfg(feature = "animated-image")]
        registry.register(Box::new(crate::AnimatedImageProvider));
        #[cfg(feature = "lottie")]
        registry.register(Box::new(crate::LottieProvider));
        #[cfg(feature = "exr")]
        registry.register(Box::new(crate::ExrProvider));
        registry
    }

    /// Those of [`Self::with_defaults`] that decode pixels and draw nothing: animated images and
    /// OpenEXR. They know their files by a signature that no SVG, PDF or Lottie file starts with.
    #[must_use]
    pub fn rasters() -> Self {
        #[allow(unused_mut)]
        let mut registry = Self::default();
        #[cfg(feature = "animated-image")]
        registry.register(Box::new(crate::AnimatedImageProvider));
        #[cfg(feature = "exr")]
        registry.register(Box::new(crate::ExrProvider));
        registry
    }

    /// Adds `provider` after those already registered.
    pub fn register(&mut self, provider: Box<dyn VisualProvider>) {
        self.providers.push(provider);
    }

    /// The registered providers' names, in priority order.
    #[must_use]
    pub fn names(&self) -> Vec<&'static str> {
        self.providers
            .iter()
            .map(|provider| provider.name())
            .collect()
    }

    /// The first provider that claims `bytes` and its report, or `None`. A claiming provider's
    /// error is returned as is; no other provider is tried.
    #[must_use]
    pub fn probe(
        &self,
        bytes: &[u8],
    ) -> Option<Result<(&'static str, ProbeReport), ExtensionError>> {
        self.providers.iter().find_map(|provider| {
            let name = provider.name();
            contained(name, || Ok(provider.probe(bytes)))
                .unwrap_or_else(|error| Some(Err(error)))
                .map(|report| report.map(|report| (name, report)))
        })
    }

    /// Whether this build opens `source`.
    #[must_use]
    pub fn supports(&self, source: &ProviderSource) -> bool {
        match source {
            ProviderSource::ImageSequence { .. } => Self::reads_image_sequences(),
            ProviderSource::Latex { .. } => Self::reads_latex(),
            other => self.named(provider_name(other)).is_some(),
        }
    }

    /// Whether this build reads image sequences, which have no registered provider.
    #[must_use]
    pub const fn reads_image_sequences() -> bool {
        cfg!(feature = "image-sequence")
    }

    /// Whether this build typesets LaTeX, which reads no file and so has no registered provider.
    #[must_use]
    pub const fn reads_latex() -> bool {
        cfg!(feature = "latex")
    }

    /// Locators [`Self::open`] reads for `source` (an image sequence's first frame).
    #[must_use]
    pub fn open_needs(&self, source: &ProviderSource) -> Vec<String> {
        match source {
            ProviderSource::ImageSequence { frames, .. } => {
                frames.first().cloned().flatten().into_iter().collect()
            }
            _ => Vec::new(),
        }
    }

    /// Opens a project's provider source from its bytes (`None` for an image sequence, whose
    /// frames come from `resolver`, and for LaTeX, which reads no file).
    ///
    /// Renders go through the same panic boundary. After one render panics, every later render
    /// fails without running provider code on the state the panic left.
    ///
    /// # Errors
    /// [`ExtensionError::Unsupported`] without a provider, [`ExtensionError::Mismatch`] for
    /// another format, or the provider's error ([`ExtensionError::Malformed`] if it panicked).
    pub fn open(
        &self,
        source: &ProviderSource,
        bytes: Option<Arc<[u8]>>,
        resolver: SharedResolver,
    ) -> Result<Box<dyn VisualSource>, ExtensionError> {
        self.open_within(source, bytes, resolver, &FrameShare::default())
    }

    /// [`Self::open`], with an image sequence or animated image holding at most `share` bytes of
    /// decoded frames, or the frame it last showed alone when that is larger. The file an animated
    /// image keeps counts too.
    ///
    /// # Errors
    /// As [`Self::open`].
    #[cfg_attr(
        not(feature = "image-sequence"),
        allow(clippy::needless_pass_by_value, unused_variables)
    )]
    pub fn open_within(
        &self,
        source: &ProviderSource,
        bytes: Option<Arc<[u8]>>,
        resolver: SharedResolver,
        share: &FrameShare,
    ) -> Result<Box<dyn VisualSource>, ExtensionError> {
        let name = provider_name(source);
        let opened = match source {
            #[cfg(feature = "image-sequence")]
            ProviderSource::ImageSequence {
                frames,
                frame_rate,
                missing,
                primaries,
                ..
            } => contained(name, || {
                crate::sequence::open_within(
                    frames,
                    *frame_rate,
                    *missing,
                    *primaries,
                    resolver,
                    share.clone(),
                )
            })?,
            #[cfg(feature = "latex")]
            ProviderSource::Latex {
                latex,
                font_size,
                color,
                display,
            } => contained(name, || {
                crate::open_latex(latex, *font_size, *color, *display)
            })?,
            other => {
                let provider = self.named(name).ok_or_else(|| {
                    ExtensionError::Unsupported(format!("this build has no {name} provider"))
                })?;
                let bytes = bytes.ok_or_else(|| {
                    ExtensionError::MissingResource("the source's own bytes".into())
                })?;
                // Open detects a format mismatch itself, so no extra probe pass is needed.
                contained(name, || {
                    provider.open_within(bytes, other, &*resolver, share)
                })?
            }
        };
        Ok(Box::new(Contained {
            name,
            source: opened,
            failed: None,
        }))
    }

    fn named(&self, name: &str) -> Option<&dyn VisualProvider> {
        self.providers
            .iter()
            .find(|provider| provider.name() == name)
            .map(AsRef::as_ref)
    }
}

/// A source whose renders go through the panic boundary.
struct Contained {
    name: &'static str,
    source: Box<dyn VisualSource>,
    /// Set once a render panics, and returned by every later render.
    failed: Option<ExtensionError>,
}

impl Contained {
    fn call<T>(
        &mut self,
        call: impl FnOnce(&mut dyn VisualSource) -> Result<T, ExtensionError>,
    ) -> Result<T, ExtensionError> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        let source = &mut *self.source;
        catch_unwind(AssertUnwindSafe(|| call(source))).unwrap_or_else(|payload| {
            let error = panicked(self.name, payload.as_ref());
            self.failed = Some(error.clone());
            Err(error)
        })
    }
}

impl VisualSource for Contained {
    fn report(&self) -> &ProbeReport {
        self.source.report()
    }

    fn render(&mut self, time: MediaTime, fit: (u32, u32)) -> Result<VisualFrame, ExtensionError> {
        self.call(|source| source.render(time, fit))
    }

    fn shape(
        &self,
        time: MediaTime,
        fit: (u32, u32),
    ) -> Option<Result<FrameShape, ExtensionError>> {
        if let Some(error) = &self.failed {
            return Some(Err(error.clone()));
        }
        catch_unwind(AssertUnwindSafe(|| self.source.shape(time, fit)))
            .unwrap_or_else(|payload| Some(Err(panicked(self.name, payload.as_ref()))))
    }

    fn draw(&mut self, shape: &FrameShape, memory: &mut [u8]) -> Result<(), ExtensionError> {
        self.call(|source| source.draw(shape, memory))
    }

    fn needs(&self, time: MediaTime) -> Vec<String> {
        if self.failed.is_some() {
            return Vec::new();
        }
        catch_unwind(AssertUnwindSafe(|| self.source.needs(time))).unwrap_or_default()
    }

    fn resident_bytes(&self) -> usize {
        catch_unwind(AssertUnwindSafe(|| self.source.resident_bytes())).unwrap_or_default()
    }

    /// None after a panic, since shared state may be what the panic left.
    fn reader(&self) -> Option<Box<dyn VisualSource>> {
        if self.failed.is_some() {
            return None;
        }
        let source = catch_unwind(AssertUnwindSafe(|| self.source.reader())).ok()??;
        Some(Box::new(Self {
            name: self.name,
            source,
            failed: None,
        }))
    }

    fn shared_bytes(&self) -> usize {
        catch_unwind(AssertUnwindSafe(|| self.source.shared_bytes())).unwrap_or_default()
    }
}

/// Runs `call`, turning a panic into the file's failure.
fn contained<T>(
    provider: &str,
    call: impl FnOnce() -> Result<T, ExtensionError>,
) -> Result<T, ExtensionError> {
    catch_unwind(AssertUnwindSafe(call))
        .unwrap_or_else(|payload| Err(panicked(provider, payload.as_ref())))
}

fn panicked(provider: &str, payload: &(dyn std::any::Any + Send)) -> ExtensionError {
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("no message");
    ExtensionError::Malformed(format!(
        "the {provider} provider failed on this file (it panicked: {message})"
    ))
}

fn provider_name(source: &ProviderSource) -> &'static str {
    match source {
        ProviderSource::Svg => "svg",
        ProviderSource::AnimatedImage => "animated-image",
        ProviderSource::Lottie { .. } => "lottie",
        ProviderSource::Exr { .. } => "exr",
        ProviderSource::Latex { .. } => "latex",
        ProviderSource::Pdf { .. } => "pdf",
        _ => "image-sequence",
    }
}
