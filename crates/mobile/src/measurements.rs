//! What the ignored measurements share.

use std::collections::HashMap;

use crate::extract_cases::tests_dir;
use crate::project_update::ProjectPart;
use crate::project_update::cut::By;

pub(crate) fn measured(line: &str) {
    use std::io::Write;

    // Rust's test harness captures the print macros only, not writes to the stderr handle.
    let _ = writeln!(std::io::stderr().lock(), "measured: {line}");
}

pub(crate) fn footprint_mib() -> String {
    let memory = alpha2_os::process_memory();
    let mib = |bytes: Option<u64>| bytes.map_or("-".to_owned(), |bytes| (bytes >> 20).to_string());
    format!(
        "footprint {} MiB, resident {} MiB",
        mib(memory.footprint_bytes),
        mib(memory.resident_bytes)
    )
}

macro_rules! light_update_measurements {
    ($measured_updates:ident) => {
        #[test]
        #[ignore = "a measurement; run it alone, for the memory of its process"]
        fn measure_light_updates() {
            $measured_updates(crate::project_update::cut::By::Text, false);
        }

        #[test]
        #[ignore = "a measurement; run it alone, for the memory of its process"]
        fn measure_light_updates_beside_a_large_data_set() {
            $measured_updates(crate::project_update::cut::By::Text, true);
        }

        #[test]
        #[ignore = "a measurement; run it alone, for the memory of its process"]
        fn measure_light_updates_by_parts() {
            $measured_updates(crate::project_update::cut::By::Parts, false);
        }

        #[test]
        #[ignore = "a measurement; run it alone, for the memory of its process"]
        fn measure_light_updates_by_parts_beside_a_large_data_set() {
            $measured_updates(crate::project_update::cut::By::Parts, true);
        }
    };
}
#[cfg_attr(
    not(any(target_os = "android", target_os = "ios")),
    expect(unused_imports)
)]
pub(crate) use light_update_measurements;

pub(crate) struct LightDrag {
    data_set: Option<String>,
}

impl LightDrag {
    const SAMPLES: usize = 15_822;
    const CHANNELS: usize = 56;
    const UPDATES: usize = 60;

    const DATA_SET: u64 = 1;

    pub(crate) fn new(large_data: bool) -> Self {
        let values = (0..Self::SAMPLES * Self::CHANNELS).map(|index| (index * 7919) % 1000);
        let list =
            |numbers: &mut dyn Iterator<Item = String>| numbers.collect::<Vec<_>>().join(",");
        Self {
            data_set: large_data.then(|| {
                format!(
                    r#"{{"id":"face","kind":"scalars","anchor":{{"type":"timeline"}},"interpolation":"linear","channels":[{}],"times":[{}],"values":[{}]}}"#,
                    list(&mut (0..Self::CHANNELS).map(|channel| format!("\"c{channel}\""))),
                    list(&mut (0..Self::SAMPLES).map(|sample| (sample * 4_000).to_string())),
                    list(&mut values.map(|thousandths| format!("0.{thousandths:03}"))),
                )
            }),
        }
    }

    fn values(&self) -> usize {
        self.data_set
            .as_ref()
            .map_or(0, |_| Self::SAMPLES * Self::CHANNELS)
    }

    fn project(step: usize, data: &str) -> String {
        let end = 5 * alpha2_time::TICKS_PER_SECOND;
        let start = step * 4_000;
        format!(
            r#"{{"schema_version":1,"id":"drag","name":"drag","settings":{{"width":640,"height":360,"frame_rate":{{"num":30,"den":1}},"sample_rate":48000}},"sources":[{{"id":"picture","locator":"picture.png","kind":"image"}},{{"id":"fill","kind":"generated","generator":{{"type":"fill","paint":{{"type":"solid","color":{{"red":1,"green":0,"blue":0,"alpha":1}}}}}}}}],"timeline":{{"tracks":[{{"id":"under","name":"Under","kind":"video","clips":[{{"id":"picture-clip","source_id":"picture","timeline_range":{{"start":0,"end":{end}}},"source_range":{{"start":0,"end":{end}}}}}]}},{{"id":"over","name":"Over","kind":"video","clips":[{{"id":"light","source_id":"fill","timeline_range":{{"start":{start},"end":{end}}},"source_range":{{"start":{start},"end":{end}}}}}]}}]}},"data":[{data}]}}"#
        )
    }

    fn request(&self, step: usize) -> crate::PlayerRequest {
        crate::PlayerRequest {
            project_json: Self::project(step, self.data_set.as_deref().unwrap_or_default()),
            assets: HashMap::from([(
                "picture".to_owned(),
                tests_dir()
                    .join("corpus/cross_topology_parity.png")
                    .to_string_lossy()
                    .into_owned(),
            )]),
            ..crate::PlayerRequest::default()
        }
    }

    pub(crate) fn left_out(&self) -> String {
        let list = self
            .data_set
            .iter()
            .map(|_| serde_json::json!({"place": "/data", "index": 0, "key": Self::DATA_SET}));
        serde_json::Value::from_iter(list).to_string()
    }

    pub(crate) fn missing_parts(&self, player: &crate::Player) -> Vec<ProjectPart> {
        self.data_set
            .iter()
            .filter(|_| !player.holds(Self::DATA_SET))
            .map(|json| ProjectPart {
                key: Self::DATA_SET,
                json: json.clone(),
                left_out: None,
            })
            .collect()
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    pub(crate) fn update_beside(
        &self,
        player: &crate::Player,
        request: crate::PlayerRequest,
    ) -> Result<(), crate::Alpha2Error> {
        let request = crate::PlayerRequest {
            project_json: request.project_json.replacen('{', r#"{"data":[],"#, 1),
            ..request
        };
        player.update_parts(request, self.left_out(), self.missing_parts(player))
    }

    fn update(&self, by: By, player: &crate::Player, step: usize) -> f64 {
        let mut request = self.request(step);
        let (left_out, parts) = match by {
            By::Text => (String::new(), Vec::new()),
            By::Parts => {
                request.project_json = Self::project(step, "");
                (self.left_out(), self.missing_parts(player))
            }
        };
        let sent = std::time::Instant::now();
        match by {
            By::Text => player.update(request),
            By::Parts => player.update_parts(request, left_out, parts),
        }
        .expect("update");
        sent.elapsed().as_secs_f64() * 1_000.0
    }

    fn measure(&self, by: By, player: &crate::Player) {
        use std::time::{Duration, Instant};

        let first = self.update(by, player, 0);
        let mut taken = Vec::new();
        let mut next = Instant::now();
        for step in 1..=Self::UPDATES {
            taken.push(self.update(by, player, step % 30));
            next += Duration::from_secs(1) / 60;
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        measured(&format!(
            "updates by {by:?} beside {} values, on the caller's thread: first {first:.2} ms, then \
             {}; {}",
            self.values(),
            Spread::of(&taken),
            footprint_mib()
        ));
        assert_eq!(player.last_error(), None);
    }
}

pub(crate) struct Spread {
    count: usize,
    median: f64,
    ninetieth_percentile: f64,
    longest: f64,
}

impl Spread {
    pub(crate) fn of(milliseconds: &[f64]) -> Self {
        let mut sorted = milliseconds.to_vec();
        sorted.sort_by(f64::total_cmp);
        let share = |percent: usize| sorted[(sorted.len() * percent).div_ceil(100) - 1];
        Self {
            count: sorted.len(),
            median: share(50),
            ninetieth_percentile: share(90),
            longest: share(100),
        }
    }
}

impl std::fmt::Display for Spread {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} with median {:.2} ms, 90th percentile {:.2} ms, longest {:.2} ms",
            self.count, self.median, self.ninetieth_percentile, self.longest
        )
    }
}

pub(crate) fn measured_light_updates(
    by: By,
    large_data: bool,
    on: impl FnOnce(crate::PlayerRequest, &dyn Fn(&crate::Player)),
) {
    let drag = LightDrag::new(large_data);
    measured(&format!("before the player: {}", footprint_mib()));
    on(drag.request(0), &|player| drag.measure(by, player));
}

#[test]
#[ignore = "a measurement"]
fn time_the_steps_of_an_update_by_parts() {
    use alpha2_engine::EngineProject;
    use alpha2_model::{LeftOut, ProjectParts};

    const RUNS: usize = 60;

    for large_data in [false, true] {
        let drag = LightDrag::new(large_data);
        let json = LightDrag::project(0, "");
        let left_out: Vec<LeftOut> = serde_json::from_str(&drag.left_out()).expect("a list");
        let sent = drag
            .data_set
            .iter()
            .map(|json| alpha2_model::ProjectPart {
                key: LightDrag::DATA_SET,
                json,
                left_out: &[],
            })
            .collect::<Vec<_>>();
        let held = ProjectParts::load(None, &json, &left_out, &sent).expect("loads");
        let project = held.project();
        let snapshot = EngineProject::of_valid(project.clone()).expect("indexed");
        let timed = |step: &str, run: &dyn Fn()| {
            let taken = (0..RUNS)
                .map(|_| {
                    let started = std::time::Instant::now();
                    run();
                    started.elapsed().as_secs_f64() * 1_000.0
                })
                .collect::<Vec<_>>();
            measured(&format!(
                "{step} beside {} values: {}",
                drag.values(),
                Spread::of(&taken)
            ));
        };
        timed("load by parts, all held", &|| {
            drop(ProjectParts::load(Some(&held), &json, &left_out, &[]).expect("loads"));
        });
        timed("of that the copy", &|| {
            drop(alpha2_model::Project::clone(project));
        });
        timed("of that the validation", &|| {
            project.validate().expect("valid");
        });
        timed("the snapshot after another", &|| {
            drop(EngineProject::of_valid_after(project.clone(), Some(&snapshot)).expect("indexed"));
        });
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod without_window {
    use super::{By, measured_light_updates};
    use crate::{Alpha2, EngineConfig};

    fn measured_updates(by: By, large_data: bool) {
        measured_light_updates(by, large_data, |request, measure| {
            let player = crate::Player::new(Alpha2::new(EngineConfig::default()), request);
            let player = player.expect("player");
            measure(&player);
            player.end();
        });
    }

    light_update_measurements!(measured_updates);
}
