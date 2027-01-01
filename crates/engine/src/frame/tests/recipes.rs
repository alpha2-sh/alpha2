//! The projects of `docs/recipes/`: each loads and draws one frame alike on both renderers.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use alpha2_render::{CpuImage, CpuRenderer, CpuSource, Lut3dData, RenderControls, UploadTexture};

use super::text_look::{fixture_texts, look_renderer};
use super::*;
use crate::FramesWithText;

fn recipes() -> Vec<PathBuf> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cases/recipes");
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&directory)
        .expect("recipe directory")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    paths.sort();
    paths
}

fn middle_of_clips_and_cues(project: &alpha2_model::Project) -> MediaTime {
    let end = project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| {
            let clips = track.clips.iter().map(|clip| clip.timeline_range.end());
            let cues = track
                .captions
                .iter()
                .flat_map(|captions| captions.cues.iter().map(|cue| cue.timeline_range.end()));
            clips.chain(cues)
        })
        .max()
        .expect("a recipe shows something");
    MediaTime::from_ticks(end.ticks() / 2)
}

fn grained_skin(x: u32, y: u32) -> [u8; 4] {
    let grain = u8::try_from((x * 7 + y * 13) % 5).expect("below five") * 8;
    [208 + grain, 156 + grain, 124 + grain, 255]
}

fn skin_head_and_hand_over_a_checker(size: RenderSize) -> Vec<u8> {
    let (width, height) = (size.width, size.height);
    let inside = |x: u32, y: u32, (cx, cy, rx, ry): (f64, f64, f64, f64)| {
        let dx = ((f64::from(x) + 0.5) / f64::from(width) - cx) / rx;
        let dy = ((f64::from(y) + 0.5) / f64::from(height) - cy) / ry;
        dx * dx + dy * dy <= 1.0
    };
    (0..height)
        .flat_map(|y| {
            (0..width).flat_map(move |x| {
                let feature = [
                    (0.38, 0.42, 0.025, 0.035),
                    (0.46, 0.42, 0.025, 0.035),
                    (0.42, 0.63, 0.05, 0.025),
                ]
                .into_iter()
                .any(|ellipse| inside(x, y, ellipse));
                if feature {
                    [60, 30, 32, 255]
                } else if inside(x, y, (0.42, 0.5, 0.15, 0.36))
                    || inside(x, y, (0.76, 0.8, 0.08, 0.16))
                {
                    grained_skin(x, y)
                } else if (x * 16 / width + y * 9 / height) % 2 == 0 {
                    [30, 90, 160, 255]
                } else {
                    [20, 140, 130, 255]
                }
            })
        })
        .collect()
}

fn luts(project: &alpha2_model::Project, directory: &Path) -> Vec<(String, Lut3dData)> {
    project
        .effect_resources
        .iter()
        .map(|resource| {
            let text = std::fs::read_to_string(directory.join(&resource.locator))
                .expect("the recipe's LUT file");
            (
                resource.id.as_str().to_owned(),
                Lut3dData::from_cube(&text).expect("a valid cube"),
            )
        })
        .collect()
}

struct Lent<'a>(&'a UploadTexture);

impl FrameProvider for Lent<'_> {
    fn texture_for(&self, _: &SourceId, _: MediaTime) -> Option<SourceView<'_>> {
        Some(SourceView::from(self.0))
    }
}

struct LentCpu<'a>(&'a CpuSource);

impl FrameProvider for LentCpu<'_> {
    fn texture_for(&self, _: &SourceId, _: MediaTime) -> Option<SourceView<'_>> {
        Some(SourceView::cpu(self.0))
    }
}

struct NoPictures;

impl FrameProvider for NoPictures {
    fn texture_for(&self, _: &SourceId, _: MediaTime) -> Option<SourceView<'_>> {
        None
    }
}

/// Mirrors `Tolerance::Steps` of the render crate's CPU parity tests.
fn assert_drawn_alike(name: &str, gpu: &[u8], cpu: &[u8]) {
    const LOOSE_SHARE: usize = 500;
    assert_eq!(gpu.len(), cpu.len(), "{name}");
    let over_four = gpu
        .iter()
        .zip(cpu)
        .filter(|(a, b)| a.abs_diff(**b) > 4)
        .count();
    assert!(
        over_four <= gpu.len().div_ceil(LOOSE_SHARE),
        "{name}: {over_four} of {} samples differ by more than 4",
        gpu.len()
    );
}

/// An 8-bit intermediate rounds every pass, and edge filters amplify the steps.
fn assert_drawn_near(name: &str, gpu: &[u8], cpu: &[u8]) {
    const MEAN_CODES: u64 = 3;
    assert_eq!(gpu.len(), cpu.len(), "{name}");
    let total: u64 = gpu
        .iter()
        .zip(cpu)
        .map(|(a, b)| u64::from(a.abs_diff(*b)))
        .sum();
    assert!(
        total <= MEAN_CODES * gpu.len() as u64,
        "{name}: {total} codes of difference over {} samples",
        gpu.len()
    );
}

#[test]
fn every_recipe_loads_and_draws_alike_on_the_cpu_and_the_gpu() {
    let _lock = gpu_test_lock();
    let on_gpu = look_renderer();
    let cpu = CpuRenderer::new(2);
    cpu.set_quality_controls(on_gpu.quality_controls().max_filter_samples);
    let paths = recipes();
    assert!(!paths.is_empty(), "no recipe fixtures");
    for path in paths {
        let name = path
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        let json = std::fs::read_to_string(&path).expect("recipe");
        let model = alpha2_model::Project::from_json(&json)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        let time = middle_of_clips_and_cues(&model);
        for (id, lut) in luts(&model, path.parent().expect("directory")) {
            on_gpu.register_lut3d(id.as_str(), &lut).expect("GPU LUT");
            cpu.register_lut3d(id.as_str(), &lut).expect("CPU LUT");
        }
        let size = RenderSize::new(model.settings.width, model.settings.height).expect("size");
        let project =
            crate::EngineProject::new(model).unwrap_or_else(|error| panic!("{name}: {error}"));
        let picture = skin_head_and_hand_over_a_checker(size);
        let uploaded = on_gpu.upload_rgba8(size, &picture).expect("upload");
        let source = CpuSource::image(Arc::new(
            CpuImage::from_premultiplied_rgba8(size, &picture).expect("picture"),
        ));

        let mut texts = fixture_texts();
        texts
            .prepare_at(&cpu, &project, time, size)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        let frame = project.evaluate(time).expect("frame");
        let drawn = cpu
            .render_frame(
                size,
                &frame,
                &FramesWithText::new(&LentCpu(&source), &texts),
            )
            .unwrap_or_else(|error| panic!("{name}: {error}"))
            .texture
            .expect("a complete frame")
            .read_rgba8();

        let mut texts = fixture_texts();
        texts
            .prepare_at(&on_gpu, &project, time, size)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        let scope = gpu()
            .device()
            .push_error_scope(wgpu::ErrorFilter::Validation);
        let output = on_gpu
            .render_frame(size, &frame, &FramesWithText::new(&Lent(&uploaded), &texts))
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        let error = pollster::block_on(scope.pop());
        assert!(error.is_none(), "{name}: {error:?}");
        let rendered = read_rgba8(&on_gpu, &output.texture.expect("a complete frame"));

        if rgba8_intermediate(&on_gpu) {
            assert_drawn_near(&name, &rendered, &drawn);
        } else {
            assert_drawn_alike(&name, &rendered, &drawn);
        }
        on_gpu.clear_effect_resources();
        cpu.clear_effect_resources();
    }
}

#[test]
fn rising_lines_show_no_box_before_they_rise() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/cases/recipes/text-line-boxes-rising.json");
    let json = std::fs::read_to_string(path).expect("recipe");
    let model = alpha2_model::Project::from_json(&json).expect("loads");
    let size = RenderSize::new(model.settings.width, model.settings.height).expect("size");
    let project = crate::EngineProject::new(model).expect("a valid project");
    let cpu = CpuRenderer::new(2);
    let mut colors_at = |time: MediaTime| {
        let mut texts = fixture_texts();
        texts
            .prepare_at(&cpu, &project, time, size)
            .expect("prepares");
        let frame = project.evaluate(time).expect("frame");
        let drawn = cpu
            .render_frame(size, &frame, &FramesWithText::new(&NoPictures, &texts))
            .expect("renders")
            .texture
            .expect("a complete frame")
            .read_rgba8();
        drawn
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
    };
    assert_eq!(colors_at(MediaTime::ZERO), 1, "only the backdrop");
    assert!(colors_at(MediaTime::from_ticks(200_000)) > 1);
}
