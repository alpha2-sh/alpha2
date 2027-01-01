// OpenEXR expectations are exact: every value is a half float.
#![allow(clippy::float_cmp, clippy::cast_precision_loss)]

#[cfg(any(feature = "svg", feature = "image-sequence", feature = "lottie"))]
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use alpha2_model::{MissingFrames, ProviderSource};
use alpha2_time::{FrameRate, MediaTime};

#[cfg(any(
    feature = "svg",
    feature = "animated-image",
    feature = "lottie",
    feature = "exr"
))]
use crate::Diagnostic;
#[cfg(any(feature = "image-sequence", feature = "exr"))]
use crate::FramePixels;
#[cfg(any(feature = "animated-image", feature = "image-sequence"))]
use crate::premultiply;
use crate::{ExtensionError, Format, NoResources, Registry, ResourceResolver, Timing};

mod animations;
#[cfg(feature = "exr")]
mod exr_images;
pub(crate) mod hostile;
#[cfg(any(
    feature = "svg",
    feature = "animated-image",
    feature = "image-sequence",
    feature = "lottie"
))]
mod image_limits;
#[cfg(feature = "latex")]
mod latex_formulas;
#[cfg(feature = "lottie")]
mod lottie_documents;
#[cfg(feature = "lottie")]
mod lottie_layers;
#[cfg(any(feature = "svg", feature = "lottie"))]
mod nested_images;
#[cfg(feature = "pdf")]
mod pdf_documents;
#[cfg(feature = "pdf")]
mod pdf_glyphs;
#[cfg(feature = "pdf")]
mod pdf_jbig2;
#[cfg(feature = "pdf")]
mod pdf_pages;
mod providers;
#[cfg(feature = "image-sequence")]
mod sequences;
#[cfg(feature = "svg")]
mod svg_documents;
#[cfg(feature = "svg")]
mod svg_styles;

fn corpus(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus/extensions")
        .join(name)
}

fn bytes(name: &str) -> Arc<[u8]> {
    std::fs::read(corpus(name)).expect("corpus file").into()
}

#[cfg(any(
    feature = "svg",
    feature = "animated-image",
    feature = "image-sequence",
    feature = "lottie",
    feature = "exr"
))]
fn ms(value: i64) -> MediaTime {
    MediaTime::from_ticks(value * 120)
}

#[cfg(any(feature = "svg", feature = "image-sequence", feature = "lottie"))]
#[derive(Clone)]
struct Files {
    files: HashMap<String, Arc<[u8]>>,
    fonts: Vec<Arc<[u8]>>,
}

#[cfg(any(feature = "svg", feature = "image-sequence", feature = "lottie"))]
impl ResourceResolver for Files {
    fn bytes(&self, locator: &str) -> Result<Arc<[u8]>, ExtensionError> {
        self.files
            .get(locator)
            .cloned()
            .ok_or_else(|| ExtensionError::MissingResource(locator.to_owned()))
    }

    fn fonts(&self) -> Vec<Arc<[u8]>> {
        self.fonts.clone()
    }
}

#[cfg(feature = "image-sequence")]
fn sequence_files() -> Files {
    Files {
        files: (7..=10)
            .map(|number| {
                let name = format!("sequence_{number:04}.png");
                (name.clone(), bytes(&name))
            })
            .collect(),
        fonts: Vec::new(),
    }
}

#[cfg(feature = "image-sequence")]
fn sequence(frames: &[Option<&str>], missing: MissingFrames) -> ProviderSource {
    ProviderSource::ImageSequence {
        frames: frames
            .iter()
            .map(|frame| frame.map(str::to_owned))
            .collect(),
        frame_rate: FrameRate::new(10, 1).expect("rate"),
        start_number: 7,
        missing,
        primaries: None,
    }
}

#[cfg(any(feature = "svg", feature = "lottie"))]
fn pixel(frame: &crate::VisualFrame, x: usize, y: usize) -> [u8; 4] {
    let at = (y * frame.width as usize + x) * 4;
    <[u8; 4]>::try_from(&frame.pixels.rgba8().expect("rgba8")[at..at + 4]).expect("pixel")
}

#[cfg(any(
    feature = "animated-image",
    feature = "image-sequence",
    feature = "lottie",
    feature = "svg"
))]
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// The address of a frame's pixels, to check sharing.
#[cfg(all(
    feature = "svg",
    feature = "animated-image",
    feature = "image-sequence",
    feature = "lottie",
    feature = "exr"
))]
fn buffer(frame: &crate::VisualFrame) -> *const u8 {
    match &frame.pixels {
        FramePixels::Rgba8(pixels) => pixels.as_ptr(),
        FramePixels::LinearF16(halves) => halves.as_ptr().cast(),
    }
}

fn peak_mib() -> usize {
    if !cfg!(target_os = "linux") {
        return 0;
    }
    let status = std::fs::read_to_string("/proc/self/status").expect("status");
    let line = status.lines().find(|line| line.starts_with("VmHWM:"));
    let kib = line.and_then(|line| line.split_whitespace().nth(1));
    kib.and_then(|kib| kib.parse::<usize>().ok()).expect("kib") >> 10
}

fn restarted_peak_mib() -> usize {
    if cfg!(target_os = "linux") {
        // Linux proc(5): resets the peak that VmHWM reports.
        std::fs::write("/proc/self/clear_refs", "5").expect("reset");
    }
    peak_mib()
}

#[test]
#[ignore = "measures the process: run alone in release"]
fn every_hostile_document_is_refused_or_drawn_in_time() {
    let registry = Registry::with_defaults();
    let targets = [
        ("extension_svg", ProviderSource::Svg),
        ("extension_animated", ProviderSource::AnimatedImage),
        ("extension_exr", ProviderSource::Exr { primaries: None }),
        (
            "extension_lottie",
            ProviderSource::Lottie { animation: None },
        ),
        (
            "extension_pdf",
            ProviderSource::Pdf {
                page: 1,
                background: alpha2_model::Rgba::new(1.0, 1.0, 1.0, 1.0),
            },
        ),
    ];
    let mut wrong = Vec::new();
    for (target, source) in targets {
        for (name, file) in hostile::seeds(target) {
            let bytes = file.len();
            let before = restarted_peak_mib();
            let started = std::time::Instant::now();
            let drawn = registry
                .open(&source, Some(file.into()), Arc::new(NoResources))
                .and_then(|mut source| source.render(MediaTime::ZERO, (1920, 1080)));
            let took = started.elapsed().as_secs_f64();
            let grew = peak_mib().saturating_sub(before);
            let outcome = drawn.map_or_else(|error| error.to_string(), |_| "drawn".to_owned());
            println!("{name}: {bytes} bytes, {took:.2} s, {grew} MiB, {outcome:.80}");
            if took > 5.0 || grew > 1024 || bytes > 1 << 20 {
                wrong.push(name);
            }
        }
    }
    assert_eq!(wrong, Vec::<&str>::new());
}
