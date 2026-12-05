//! The renderer a session keeps for stills, frames and timeline extraction.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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

/// An open renderer with what earlier jobs registered on it.
pub(crate) struct KeptRenderer {
    pub(crate) drawing: Drawing,
    effects: RuntimeEffects,
    resources: HashMap<String, String>,
    log: Arc<GpuDiagnosticLog>,
    opened_in: Duration,
    jobs: u64,
}

impl KeptRenderer {
    /// Registers `effects` and the project's effect resources, dropping what an earlier job
    /// registered that this one does not name, and refuses a project that draws an effect whose
    /// registration failed. A resource file is read again when its path, size or modification
    /// time changed.
    pub(crate) fn prepare(
        &mut self,
        (project, snapshot): (&Project, &EngineProject),
        assets: &HashMap<String, PathBuf>,
        effects: EffectSet,
    ) -> Result<(), Alpha2Error> {
        let wanted = project
            .effect_resources
            .iter()
            .map(|resource| {
                let path = assets.get(resource.id.as_str());
                let file = path.map(|path| file_identity(path));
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
        for resource in read_resources(unregistered, assets) {
            let (id, data) = resource.map_err(Alpha2Error::invalid)?;
            self.drawing
                .register_lut3d(id, &data)
                .map_err(|reason| failed("RENDER_FAILED", reason))?;
            self.resources.insert(id.to_owned(), wanted[id].clone());
        }
        self.effects.apply(self.drawing.effect_registry(), effects);
        self.effects.check(snapshot)
    }

    /// How long opening it took, when the job holding it is the first it serves.
    pub(crate) const fn opened_for_this_job(&self) -> Option<Duration> {
        if self.jobs == 0 {
            Some(self.opened_in)
        } else {
            None
        }
    }

    fn lost(&self) -> bool {
        self.log.device_lost() || self.drawing.gpu_lost()
    }

    /// Lets go of what the job's decoders left on the renderer.
    #[cfg(target_vendor = "apple")]
    fn end_job(&mut self) {
        if let Drawing::Gpu(_, Some(frames)) = &mut self.drawing {
            frames.release_imports();
        }
    }
}

fn file_identity(path: &Path) -> Option<(u64, Option<std::time::SystemTime>)> {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()))
}

#[derive(Default)]
struct Slot {
    renderer: Option<KeptRenderer>,
    busy: bool,
}

/// A session's kept renderer and the jobs waiting for it.
#[derive(Default)]
pub(crate) struct KeptSlot {
    slot: Mutex<Slot>,
    freed: Condvar,
    discard: AtomicBool,
    opened: AtomicU64,
}

impl KeptSlot {
    /// Runs `body` with the kept renderer, opening one for `config` when there is none. Waits
    /// for a job that holds it, and while `gate` is closed before it opens a device. A renderer
    /// whose device was lost, or that [`Self::discard`] asked to drop while it was held, is
    /// dropped before this returns.
    ///
    /// # Errors
    /// [`Alpha2Error::Aborted`] once `cancel` is set while waiting; what opening the renderer or
    /// `body` met.
    pub(crate) fn with<T>(
        &self,
        (gate, cancel): (&PauseGate, &CancelToken),
        config: &EngineConfig,
        body: impl FnOnce(&mut KeptRenderer) -> Result<T, Alpha2Error>,
    ) -> Result<T, Alpha2Error> {
        let mut lease = self.lease(cancel)?;
        gate.wait(cancel);
        if cancel.is_cancelled() {
            return Err(Alpha2Error::Aborted);
        }
        let renderer = match &mut lease.renderer {
            Some(renderer) => renderer,
            empty => empty.insert(self.open(config)?),
        };
        let outcome = body(renderer);
        renderer.jobs += 1;
        outcome
    }

    /// Drops the renderer now when no job holds it, else when the job that holds it ends.
    pub(crate) fn discard(&self) {
        let idle = {
            let mut slot = self.lock();
            if slot.busy {
                self.discard.store(true, Ordering::Release);
                None
            } else {
                slot.renderer.take()
            }
        };
        drop(idle);
    }

    /// How many renderers the session has opened.
    #[cfg(test)]
    pub(crate) fn opened(&self) -> u64 {
        self.opened.load(Ordering::Acquire)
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
            slot = self
                .freed
                .wait_timeout(slot, CANCEL_POLL)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        slot.busy = true;
        let renderer = slot.renderer.take().filter(|renderer| !renderer.lost());
        drop(slot);
        Ok(Lease {
            kept: self,
            renderer,
        })
    }

    fn open(&self, config: &EngineConfig) -> Result<KeptRenderer, Alpha2Error> {
        let log = Arc::new(GpuDiagnosticLog::default());
        let started = Instant::now();
        let drawing = Drawing::open(config.renderer, config.video_frames, Some(&log))?;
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

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let discard = self.kept.discard.swap(false, Ordering::AcqRel);
        let renderer = self
            .renderer
            .take()
            .filter(|renderer| !discard && !renderer.lost());
        #[cfg(target_vendor = "apple")]
        let renderer = renderer.map(|mut renderer| {
            renderer.end_job();
            renderer
        });
        let dropped = {
            let mut slot = self.kept.lock();
            slot.busy = false;
            match renderer {
                Some(renderer) => slot.renderer.replace(renderer),
                None => None,
            }
        };
        self.kept.freed.notify_one();
        drop(dropped);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;

    use super::*;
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

    fn scratch(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("alpha2-kept-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("directory");
        directory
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
        serde_json::from_str(&engine.stills(request).expect("still")).expect("JSON")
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
        let _ = std::fs::remove_dir_all(directory);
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
        let _ = std::fs::remove_dir_all(directory);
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
            let (engine, directory) = (Arc::clone(&engine), directory.clone());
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
        let _ = std::fs::remove_dir_all(directory);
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
        let _ = std::fs::remove_dir_all(directory);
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
        let _ = std::fs::remove_dir_all(directory);
    }
}
