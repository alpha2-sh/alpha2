//! What the ignored measurements share.

use std::collections::HashMap;

use crate::extract_cases::tests_dir;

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

struct LightDrag {
    data_set: Option<String>,
}

impl LightDrag {
    const SAMPLES: usize = 15_822;
    const CHANNELS: usize = 56;
    const UPDATES: usize = 60;

    fn new(large_data: bool) -> Self {
        let values = (0..Self::SAMPLES * Self::CHANNELS).map(|index| (index * 7919) % 1000);
        let list =
            |numbers: &mut dyn Iterator<Item = String>| numbers.collect::<Vec<_>>().join(",");
        Self {
            data_set: large_data.then(|| {
                format!(
                    r#"{{"id":"face","kind":"scalars","anchor":{{"type":"source","source_id":"picture"}},"interpolation":"linear","channels":[{}],"times":[{}],"values":[{}]}}"#,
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

    fn measure(&self, player: &crate::Player) {
        use std::time::{Duration, Instant};

        let mut taken = Vec::new();
        let mut next = Instant::now();
        for step in 1..=Self::UPDATES {
            let request = self.request(step % 30);
            let sent = Instant::now();
            player.update(request).expect("update");
            taken.push(sent.elapsed().as_secs_f64() * 1_000.0);
            next += Duration::from_secs(1) / 60;
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        report_light_updates("complete text", self.values(), &taken);
        assert_eq!(player.last_error(), None);
    }
}

fn report_light_updates(sent_as: &str, values: usize, milliseconds: &[f64]) {
    let mut sorted = milliseconds.to_vec();
    sorted.sort_by(f64::total_cmp);
    let share = |percent: usize| sorted[(sorted.len() * percent).div_ceil(100) - 1];
    measured(&format!(
        "{} updates as {sent_as} beside {values} values, on the caller's thread: median {:.2} ms, \
         90th percentile {:.2} ms, longest {:.2} ms; {}",
        sorted.len(),
        share(50),
        share(90),
        share(100),
        footprint_mib()
    ));
}

pub(crate) fn measured_light_updates(
    large_data: bool,
    on: impl FnOnce(crate::PlayerRequest, &dyn Fn(&crate::Player)),
) {
    let drag = LightDrag::new(large_data);
    measured(&format!("before the player: {}", footprint_mib()));
    on(drag.request(0), &|player| drag.measure(player));
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod without_window {
    use super::measured_light_updates;
    use crate::{Alpha2, EngineConfig};

    fn measured_updates(large_data: bool) {
        measured_light_updates(large_data, |request, measure| {
            let player = crate::Player::new(Alpha2::new(EngineConfig::default()), request);
            let player = player.expect("player");
            measure(&player);
            player.end();
        });
    }

    #[test]
    #[ignore = "a measurement; run it alone, for the memory of its process"]
    fn measure_light_updates() {
        measured_updates(false);
    }

    #[test]
    #[ignore = "a measurement; run it alone, for the memory of its process"]
    fn measure_light_updates_beside_a_large_data_set() {
        measured_updates(true);
    }
}
