//! The renderer a session keeps for stills, frames and timeline extraction.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use alpha2_engine::EngineProject;
use alpha2_gpu::GpuDiagnosticLog;
use alpha2_media::CancelToken;
use alpha2_model::Project;

use crate::effects::{EffectSet, RuntimeEffects};
use crate::error::Alpha2Error;
use crate::export::{Drawing, failed, read_resources};
use crate::session::{EngineConfig, PauseGate};

const CANCEL_POLL: Duration = Duration::from_millis(20);

pub(crate) struct KeptRenderer {
    pub(crate) drawing: Drawing,
    effects: RuntimeEffects,
    resources: HashMap<String, String>,
    log: Arc<GpuDiagnosticLog>,
    opened_in: Duration,
    jobs: u64,
}

impl KeptRenderer {
    pub(crate) fn prepare(
        &mut self,
        (project, snapshot): (&Project, &EngineProject),
        effect_assets: &HashMap<String, PathBuf>,
        effects: EffectSet,
    ) -> Result<(), Alpha2Error> {
        let wanted = project
            .effect_resources
            .iter()
            .map(|resource| {
                let path = effect_assets.get(resource.id.as_str());
                let file = path.map(|path| alpha2_os::file_stamp_at(path).ok());
                (
                    resource.id.as_str(),
                    format!("{resource:?} {path:?} {file:?}"),
                )
            })
            .collect::<HashMap<_, _>>();
        let drawing = &self.drawing;
        self.resources.retain(|id, identity| {
            let kept = wanted.get(id.as_str()) == Some(identity);
            if !kept {
                drawing.unregister_resource(id);
            }
            kept
        });
        let unregistered = project
            .effect_resources
            .iter()
            .filter(|resource| !self.resources.contains_key(resource.id.as_str()))
            .collect::<Vec<_>>();
        for resource in read_resources(unregistered, effect_assets) {
            let (id, data) = resource.map_err(Alpha2Error::invalid)?;
            self.drawing.register_lut3d(id, &data).map_err(|error| {
                failed(
                    alpha2_engine::ErrorCode::of(&error)
                        .map_or("ALPHA2_ERROR", alpha2_engine::ErrorCode::as_str),
                    error.to_string(),
                )
            })?;
            self.resources.insert(id.to_owned(), wanted[id].clone());
        }
        self.effects.apply(self.drawing.effect_registry(), effects);
        self.effects.check(snapshot)
    }

    pub(crate) const fn opened_for_this_job(&self) -> Option<Duration> {
        if self.jobs == 0 {
            Some(self.opened_in)
        } else {
            None
        }
    }

    pub(crate) fn lost(&self) -> bool {
        self.log.device_lost() || self.drawing.gpu_lost()
    }

    fn end_job(&self) {
        match &self.drawing {
            Drawing::Gpu(renderer, _) => renderer.set_result_cache_budget(0),
            Drawing::Cpu(renderer, _) => renderer.set_result_cache_budget(0),
        }
        if let Drawing::Gpu(renderer, Some(frames)) = &self.drawing
            && renderer.reclaim_external_leases().is_ok()
        {
            frames.import.collect();
        }
    }
}

#[derive(Default)]
struct Slot {
    renderer: Option<KeptRenderer>,
    busy: bool,
    waiting: usize,
    discard: bool,
}

#[derive(Default)]
pub(crate) struct KeptSlot {
    slot: Mutex<Slot>,
    freed: Condvar,
    opened: AtomicU64,
    #[cfg(all(test, any(target_os = "linux", target_os = "android")))]
    pub(crate) lossy: crate::lossy::LossyDevices,
}

impl KeptSlot {
    pub(crate) fn with<T>(
        &self,
        (gate, cancel): (&PauseGate, &CancelToken),
        config: &EngineConfig,
        body: impl FnOnce(&mut KeptRenderer) -> Result<T, Alpha2Error>,
    ) -> Result<T, Alpha2Error> {
        let mut lease = loop {
            gate.wait(cancel);
            if cancel.is_cancelled() {
                return Err(Alpha2Error::Aborted);
            }
            let lease = self.lease(cancel)?;
            if gate.is_paused() {
                drop(lease);
                continue;
            }
            break lease;
        };
        let renderer = match &mut lease.renderer {
            Some(renderer) => renderer,
            empty => empty.insert(self.open(config)?),
        };
        let outcome = body(renderer);
        renderer.jobs += 1;
        outcome
    }

    pub(crate) fn is_wanted(&self) -> bool {
        self.lock().waiting > 0
    }

    pub(crate) fn discard(&self) {
        let idle = {
            let mut slot = self.lock();
            if slot.busy {
                slot.discard = true;
                None
            } else {
                slot.discard = false;
                slot.renderer.take()
            }
        };
        drop(idle);
    }

    #[cfg(test)]
    pub(crate) fn opened(&self) -> u64 {
        self.opened.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn jobs(&self) -> Option<u64> {
        self.lock().renderer.as_ref().map(|renderer| renderer.jobs)
    }

    #[cfg(test)]
    pub(crate) fn lose_device(&self) {
        if let Some(renderer) = &self.lock().renderer {
            renderer.log.push(alpha2_gpu::GpuDiagnostic::DeviceLost {
                reason: "Unknown".to_owned(),
                message: "injected by the test".to_owned(),
            });
        }
    }

    fn lease(&self, cancel: &CancelToken) -> Result<Lease<'_>, Alpha2Error> {
        let mut slot = self.lock();
        while slot.busy {
            if cancel.is_cancelled() {
                return Err(Alpha2Error::Aborted);
            }
            slot.waiting += 1;
            slot = self
                .freed
                .wait_timeout(slot, CANCEL_POLL)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            slot.waiting -= 1;
        }
        slot.busy = true;
        slot.discard = false;
        let renderer = slot.renderer.take();
        drop(slot);
        let mut lease = Lease {
            kept: self,
            renderer,
        };
        lease.drop_lost();
        Ok(lease)
    }

    fn open(&self, config: &EngineConfig) -> Result<KeptRenderer, Alpha2Error> {
        let log = Arc::new(GpuDiagnosticLog::default());
        let started = Instant::now();
        let open = || Drawing::open(config.renderer, config.video_frames, Some(&log));
        #[cfg(all(test, any(target_os = "linux", target_os = "android")))]
        let open = || self.lossy.during(open);
        let drawing = open()?;
        self.opened.fetch_add(1, Ordering::AcqRel);
        Ok(KeptRenderer {
            drawing,
            effects: RuntimeEffects::default(),
            resources: HashMap::new(),
            log,
            opened_in: started.elapsed(),
            jobs: 0,
        })
    }

    fn lock(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct Lease<'a> {
    kept: &'a KeptSlot,
    renderer: Option<KeptRenderer>,
}

impl Lease<'_> {
    fn drop_lost(&mut self) {
        self.renderer.take_if(|renderer| renderer.lost());
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        self.drop_lost();
        let renderer = self.renderer.take();
        if let Some(renderer) = &renderer {
            renderer.end_job();
        }
        let dropped = {
            let mut slot = self.kept.lock();
            let discard = std::mem::take(&mut slot.discard);
            slot.busy = false;
            match renderer {
                Some(renderer) if !discard => slot.renderer.replace(renderer),
                other => other,
            }
        };
        self.kept.freed.notify_one();
        drop(dropped);
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Barrier;

    use super::*;
    use crate::handover::Put;
    use crate::session::{Alpha2, FontFile, RendererMode, StillEntry, StillsRequest};

    fn cpu() -> EngineConfig {
        EngineConfig {
            renderer: RendererMode::Cpu,
            ..EngineConfig::default()
        }
    }

    fn tests_file(name: &str) -> PathBuf {
        crate::extract_cases::tests_dir().join(name)
    }

    fn scratch(name: &str) -> alpha2_test_support::ScratchDir {
        alpha2_test_support::scratch_dir(&format!("kept-{name}"))
    }

    fn session(config: EngineConfig) -> Arc<Alpha2> {
        let engine = Alpha2::new(config);
        engine
            .set_fonts(vec![FontFile {
                bytes: std::fs::read(tests_file("fonts/Alpha2Fixture.ttf")).expect("font"),
                face_index: 0,
            }])
            .expect("fonts");
        engine
    }

    fn still(engine: &Alpha2, directory: &Path) -> serde_json::Value {
        try_still(engine, directory).expect("still")
    }

    fn try_still(engine: &Alpha2, directory: &Path) -> Result<serde_json::Value, Alpha2Error> {
        let request = StillsRequest {
            project_json: std::fs::read_to_string(tests_file(
                "cases/host-parity-layout-project.json",
            ))
            .expect("project"),
            assets: HashMap::from([(
                "still".to_owned(),
                tests_file("corpus/parity-image.png")
                    .to_string_lossy()
                    .into_owned(),
            )]),
            stills: vec![StillEntry {
                time_ticks: 0,
                output_path: directory.join("still.png").to_string_lossy().into_owned(),
            }],
            overwrite: true,
            ..StillsRequest::default()
        };
        let report = engine.stills(request)?;
        Ok(serde_json::from_str(&report).expect("JSON"))
    }

    fn hold(kept: &Arc<KeptSlot>) -> (Arc<Barrier>, std::thread::JoinHandle<()>) {
        let (held, release) = (Arc::new(Barrier::new(2)), Arc::new(Barrier::new(2)));
        let holder = {
            let (kept, held, release) = (Arc::clone(kept), Arc::clone(&held), Arc::clone(&release));
            std::thread::spawn(move || {
                kept.with(
                    (&PauseGate::default(), &CancelToken::default()),
                    &cpu(),
                    |_| {
                        held.wait();
                        release.wait();
                        Ok(())
                    },
                )
                .expect("holds");
            })
        };
        held.wait();
        (release, holder)
    }

    #[test]
    fn two_still_calls_open_one_device() {
        let directory = scratch("twice");
        let engine = session(EngineConfig::default());
        let first = still(&engine, &directory);
        let first_png = std::fs::read(directory.join("still.png")).expect("png");
        let second = still(&engine, &directory);
        assert_eq!(engine.kept().opened(), 1);
        assert_eq!(first["renderer"], second["renderer"]);
        assert_eq!(
            std::fs::read(directory.join("still.png")).expect("png"),
            first_png
        );
    }

    #[test]
    fn a_kept_renderer_shows_the_second_calls_picture() {
        let directory = scratch("second-picture");
        let blurred = serde_json::json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": {"width": 96, "height": 64, "frame_rate": {"num": 30, "den": 1},
                         "sample_rate": 48000},
            "sources": [{"id": "still", "kind": "image", "locator": "asset://still"}],
            "compositions": [{"id": "blur", "output": "e", "nodes": [
                {"id": "clip", "op": {"type": "clip"}},
                {"id": "e", "op": {"type": "effect", "input": "clip",
                                   "effect": {"id": "alpha2.effect.gaussian-blur", "version": 1}}}]}],
            "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [
                {"id": "c", "source_id": "still", "composition": {"id": "blur"},
                 "timeline_range": {"start": 0, "end": 240_000},
                 "source_range": {"start": 0, "end": 240_000}}]}]}
        })
        .to_string();
        let draw = |engine: &Alpha2, picture: &str| {
            let output = directory.join("still.png");
            let request = StillsRequest {
                project_json: blurred.clone(),
                assets: HashMap::from([(
                    "still".to_owned(),
                    tests_file(picture).to_string_lossy().into_owned(),
                )]),
                stills: vec![StillEntry {
                    time_ticks: 0,
                    output_path: output.to_string_lossy().into_owned(),
                }],
                overwrite: true,
                ..StillsRequest::default()
            };
            engine.stills(request).expect("still");
            std::fs::read(output).expect("png")
        };
        let pictures = [
            "corpus/parity-image.png",
            "corpus/cross_topology_parity.png",
        ];
        for config in [cpu(), EngineConfig::default()] {
            let kept = session(config.clone());
            let shown = pictures.map(|picture| draw(&kept, picture));
            let alone = pictures.map(|picture| draw(&session(config.clone()), picture));
            assert_eq!(kept.kept().opened(), 1);
            assert_ne!(shown[0], shown[1]);
            assert!(shown == alone, "a call shows an earlier call's picture");
        }
    }

    #[test]
    fn a_memory_warning_drops_the_kept_renderer_and_the_next_call_opens_one() {
        let directory = scratch("warning");
        let engine = session(cpu());
        still(&engine, &directory);
        engine.memory_warning();
        assert!(engine.kept().lock().renderer.is_none());
        still(&engine, &directory);
        engine.pause();
        assert!(engine.kept().lock().renderer.is_none());
        engine.resume();
        still(&engine, &directory);
        assert_eq!(engine.kept().opened(), 3);
    }

    #[test]
    fn a_memory_warning_while_a_job_holds_the_renderer_drops_it_when_the_job_ends() {
        let kept = Arc::new(KeptSlot::default());
        let (release, holder) = hold(&kept);
        kept.discard();
        release.wait();
        holder.join().expect("holder");
        assert!(kept.lock().renderer.is_none());
        assert_eq!(kept.opened(), 1);
    }

    #[test]
    fn a_second_job_waits_for_the_first() {
        let directory = scratch("waits");
        let engine = session(cpu());
        let (release, holder) = hold(&engine.kept());
        let (done, finished) = std::sync::mpsc::channel();
        let second = {
            let (engine, directory) = (Arc::clone(&engine), directory.to_path_buf());
            std::thread::spawn(move || {
                let answer = still(&engine, &directory);
                let _ = done.send(());
                answer
            })
        };
        assert!(
            finished.recv_timeout(Duration::from_millis(300)).is_err(),
            "the still waits while another job holds the renderer"
        );
        release.wait();
        holder.join().expect("holder");
        finished
            .recv_timeout(Duration::from_secs(60))
            .expect("the still runs once the renderer is free");
        assert_eq!(second.join().expect("still")["renderer"], "cpu");
        assert_eq!(engine.kept().opened(), 1);
    }

    #[test]
    fn a_job_waiting_for_the_renderer_stops_when_cancelled() {
        let kept = Arc::new(KeptSlot::default());
        let (release, holder) = hold(&kept);
        let cancel = CancelToken::default();
        cancel.cancel();
        let waited = kept.with((&PauseGate::default(), &cancel), &cpu(), |_| Ok(()));
        assert!(matches!(waited, Err(Alpha2Error::Aborted)), "{waited:?}");
        release.wait();
        holder.join().expect("holder");
    }

    #[test]
    fn a_lost_device_is_replaced() {
        let directory = scratch("lost");
        let engine = session(cpu());
        still(&engine, &directory);
        engine.kept().lose_device();
        still(&engine, &directory);
        assert_eq!(engine.kept().opened(), 2);
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn a_device_lost_between_two_jobs_is_replaced_before_the_second() {
        crate::own_process::in_own_process(|| {
            let directory = scratch("lost-between");
            let engine = session(EngineConfig {
                renderer: RendererMode::Gpu,
                ..EngineConfig::default()
            });
            engine.kept().lossy.enable();
            match try_still(&engine, &directory) {
                Err(Alpha2Error::GpuInitFailed { reason }) => {
                    alpha2_test_support::skip!(
                        alpha2_test_support::Capability::GpuRenderer,
                        "{reason}"
                    );
                    return;
                }
                drawn => drop(drawn.expect("still")),
            }
            let Some(switch) = engine.kept().lossy.newest() else {
                alpha2_test_support::skip!(
                    alpha2_test_support::Capability::Vulkan,
                    "no Vulkan 1.2 device"
                );
                return;
            };
            switch.lose_now();
            still(&engine, &directory);
            assert_eq!(engine.kept().opened(), 2);
        });
    }

    #[test]
    fn resources_are_registered_by_difference_and_an_edited_file_is_read_again() {
        let directory = scratch("resources");
        let grade = directory.join("grade.cube");
        std::fs::copy(tests_file("corpus/parity-grade.cube"), &grade).expect("copy");
        let project = |ids: &[&str]| {
            let resources = ids
                .iter()
                .map(|id| serde_json::json!({ "id": id, "kind": "lut3d", "locator": format!("asset://{id}") }))
                .collect::<Vec<_>>();
            let project = Project::from_json(
                &serde_json::json!({
                    "schema_version": 1, "id": "luts", "name": "LUTs",
                    "settings": { "width": 16, "height": 16,
                        "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48000 },
                    "sources": [], "effect_resources": resources,
                    "timeline": { "tracks": [] },
                })
                .to_string(),
            )
            .expect("project");
            let snapshot = EngineProject::new(project.clone()).expect("snapshot");
            (project, snapshot)
        };
        let assets = HashMap::from([
            ("a".to_owned(), grade.clone()),
            ("b".to_owned(), grade.clone()),
        ]);
        let kept = KeptSlot::default();
        let registered = |ids: &[&str]| {
            let (project, snapshot) = project(ids);
            kept.with(
                (&PauseGate::default(), &CancelToken::default()),
                &cpu(),
                |renderer| {
                    renderer.prepare((&project, &snapshot), &assets, EffectSet::default())?;
                    let mut ids = renderer.resources.keys().cloned().collect::<Vec<_>>();
                    ids.sort();
                    Ok((ids, renderer.resources.clone()))
                },
            )
            .expect("prepared")
        };
        let (ids, before) = registered(&["a", "b"]);
        assert_eq!(ids, ["a", "b"]);
        let (ids, same) = registered(&["a"]);
        assert_eq!(ids, ["a"]);
        assert_eq!(same["a"], before["a"]);
        let mut text = std::fs::read_to_string(&grade).expect("cube");
        text.push('\n');
        std::fs::write(&grade, text).expect("edit");
        let (_, edited) = registered(&["a"]);
        assert_ne!(edited["a"], before["a"], "the edited file is read again");
        let date = std::fs::metadata(&grade)
            .and_then(|metadata| metadata.modified())
            .expect("date");
        let next = directory.join("next.cube");
        let length = usize::try_from(std::fs::metadata(&grade).expect("cube").len()).expect("size");
        let mut other = b"LUT_3D_SIZE 2\n".to_vec();
        other.extend(b"0.5 0.5 0.5\n".repeat(8));
        other.resize(length, b'\n');
        std::fs::write(&next, other).expect("write");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&next)
            .and_then(|next| next.set_modified(date))
            .expect("set the date");
        std::fs::rename(&next, &grade).expect("replace");
        let (_, replaced) = registered(&["a"]);
        assert_ne!(
            replaced["a"], edited["a"],
            "a file of the same length and date is read again"
        );
        std::fs::remove_file(&grade).expect("remove");
        let (project, snapshot) = project(&["a"]);
        let refused = kept.with(
            (&PauseGate::default(), &CancelToken::default()),
            &cpu(),
            |renderer| renderer.prepare((&project, &snapshot), &assets, EffectSet::default()),
        );
        assert!(
            matches!(&refused, Err(Alpha2Error::InvalidInput { .. })),
            "{refused:?}"
        );
    }

    #[test]
    fn racing_lease_drop_and_discard_never_leaks_a_renderer() {
        let kept = Arc::new(KeptSlot::default());
        for _ in 0..200 {
            let started = Arc::new(Barrier::new(2));
            let worker = {
                let (kept, started) = (Arc::clone(&kept), Arc::clone(&started));
                std::thread::spawn(move || {
                    kept.with(
                        (&PauseGate::default(), &CancelToken::default()),
                        &cpu(),
                        |_| {
                            started.wait();
                            Ok(())
                        },
                    )
                    .expect("worker");
                })
            };
            started.wait();
            kept.discard();
            worker.join().expect("worker");
            let slot = kept.lock();
            assert!(slot.renderer.is_none());
            assert!(!slot.busy);
            assert!(!slot.discard);
        }
        kept.with(
            (&PauseGate::default(), &CancelToken::default()),
            &cpu(),
            |_| Ok(()),
        )
        .expect("reopen");
        assert!(kept.lock().renderer.is_some());
    }

    #[test]
    fn stills_releases_kept_lease_when_paused_mid_batch() {
        let engine = session(cpu());
        let request = StillsRequest {
            project_json: std::fs::read_to_string(tests_file(
                "cases/host-parity-layout-project.json",
            ))
            .expect("project"),
            assets: HashMap::from([(
                "still".to_owned(),
                tests_file("corpus/parity-image.png")
                    .to_string_lossy()
                    .into_owned(),
            )]),
            overwrite: true,
            ..StillsRequest::default()
        };
        let (paused_tx, paused_rx) = std::sync::mpsc::channel();
        let worker = {
            let engine = Arc::clone(&engine);
            std::thread::spawn(move || {
                let gate = engine.pause_gate();
                let kept = engine.kept();
                let config = engine.engine_config().clone();
                let fonts = engine.fonts();
                let budget = engine.frame_budget(64 << 20);
                let mut seen = Vec::new();
                crate::stills::render_each(
                    &request,
                    (&gate, &CancelToken::default()),
                    (&kept, &config, &fonts),
                    (engine.video_backends(), engine.decode_preference()),
                    &budget,
                    [(0, 0), (1, 4_000)],
                    |index, frame, _| {
                        frame?;
                        seen.push(index);
                        if index == 0 {
                            engine.pause();
                            let _ = paused_tx.send(());
                        }
                        Ok(Put::Taken)
                    },
                )
                .expect("stills");
                seen
            })
        };
        paused_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("first frame paused");
        let kept = engine.kept();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let slot = kept.lock();
            if !slot.busy && slot.renderer.is_none() {
                break;
            }
            drop(slot);
            std::thread::sleep(Duration::from_millis(5));
        }
        {
            let slot = kept.lock();
            assert!(!slot.busy);
            assert!(slot.renderer.is_none());
        }
        engine.resume();
        let seen = worker.join().expect("worker");
        assert_eq!(seen, [0, 1]);
        assert_eq!(engine.kept().opened(), 2);
    }
}
