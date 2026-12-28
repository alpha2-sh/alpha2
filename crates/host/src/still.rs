//! Frames of a project written as PNG files or answered as PNG attachments.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use alpha2_host_protocol::host_frames::Attachment;
use alpha2_native::{ExistingOutput, OutputTarget};
use alpha2_time::MediaTime;
use serde_json::{Value, json};

use crate::error::HostPipelineError;
use crate::host::{Host, written_path};
use crate::protocol::StillEntry;
use crate::still_session::{StillInputs, StillPixels, StillSession, StillTimes, StillTimings};

/// What one response carries in attachments, the most a frame holds.
const MAX_RESPONSE_ATTACHMENT_BYTES: u64 = u32::MAX as u64;

impl Host {
    /// Renders in time order so every decoder only moves forward, and answers in request order.
    pub(crate) fn render_stills(
        &mut self,
        inputs: StillInputs<'_>,
        stills: &[StillEntry],
        existing: ExistingOutput,
        written: &mut Vec<PathBuf>,
    ) -> Result<Value, HostPipelineError> {
        let started = Instant::now();
        let mut order = (0..stills.len()).collect::<Vec<_>>();
        order.sort_by_key(|&index| (stills[index].time, index));
        let times = stills
            .iter()
            .map(|still| MediaTime::from_ticks(still.time))
            .collect::<Vec<_>>();
        let mut session = StillSession::open(self, inputs, &StillTimes::Listed(&times))?;
        let mut writing = Duration::ZERO;
        let mut answers = vec![Value::Null; stills.len()];
        let mut pngs: Vec<(usize, Vec<u8>)> = Vec::new();
        let mut attached = 0_u64;
        for index in order {
            let still = session.frame(self, times[index])?;
            let write_started = Instant::now();
            let mut answer = json!({
                "frameTime": still.time.ticks(),
                "width": still.width,
                "height": still.height,
            });
            if let Some(output) = &stills[index].output {
                let published = write_still(output, existing, &still, written)?;
                written.push(output.clone());
                answer["output"] = json!(written_path(output));
                answer["publish"] = crate::host::publish_json(Some(published));
            } else {
                let png =
                    alpha2_host_media::partial::png_bytes(still.width, still.height, &still.rgba)
                        .map_err(|error| HostPipelineError::coded("ENCODE_ERROR", error))?;
                attached = attached.saturating_add(png.len() as u64);
                if attached > MAX_RESPONSE_ATTACHMENT_BYTES {
                    return Err(HostPipelineError::resource_limit(format!(
                        "the stills without an output are over {MAX_RESPONSE_ATTACHMENT_BYTES} \
                         bytes of PNG, more than one response carries; give some an output"
                    )));
                }
                answer["output"] = Value::Null;
                pngs.push((index, png));
            }
            writing += write_started.elapsed();
            answers[index] = answer;
        }
        let timings = session.timings;
        session.finish()?;
        // Attached in request order, which is the order their indices were given in.
        pngs.sort_by_key(|(index, _)| *index);
        for (attachment, (index, _)) in pngs.iter().enumerate() {
            answers[*index]["attachment"] = json!(attachment);
        }
        self.reply_attachments = pngs
            .into_iter()
            .map(|(_, bytes)| Attachment {
                kind: "image/png".to_owned(),
                bytes,
            })
            .collect();
        let mut result = self.response_metadata(started.elapsed().as_secs_f64() * 1_000.0);
        result["stills"] = Value::Array(answers);
        result["timings"] = timings_json(timings, writing);
        result["unmatchedFontFamilies"] = json!(self.unmatched_font_families());
        Ok(result)
    }
}

fn write_still(
    output: &std::path::Path,
    existing: ExistingOutput,
    still: &StillPixels,
    written: &[PathBuf],
) -> Result<alpha2_native::PublishReport, HostPipelineError> {
    // A link or a second name of a folder can still name a file an earlier still wrote.
    if let Some(earlier) = written
        .iter()
        .find(|earlier| alpha2_os::same_file_at(output, earlier).unwrap_or(false))
    {
        return Err(HostPipelineError::coded(
            "INVALID_INPUT",
            format!(
                "two stills write one file: {} and {}",
                earlier.display(),
                output.display()
            ),
        ));
    }
    alpha2_native::write_png(
        OutputTarget {
            path: output.to_owned(),
            existing,
        },
        still.width,
        still.height,
        &still.rgba,
    )
    .map_err(|error| crate::encode::encode_failure("writing a still", error))
}

fn timings_json(session: StillTimings, writing: Duration) -> Value {
    let ms = |duration: Duration| duration.as_secs_f64() * 1_000.0;
    json!({
        "decodeMs": ms(session.decode),
        "renderMs": ms(session.render),
        "writeMs": ms(writing),
    })
}
