use alpha2_plugin_abi::records::{Record, encode, mask_format};

/// Where a step's values go. They are sent to the host, which validates them as the session does,
/// when the step returns.
#[derive(Debug, Default)]
pub struct Emitter {
    outputs: Vec<String>,
    pub(crate) records: Vec<u8>,
    pub(crate) logs: Vec<(u32, String)>,
    pub(crate) unknown: Option<String>,
}

impl Emitter {
    pub(crate) fn new(outputs: Vec<String>) -> Self {
        Self {
            outputs,
            ..Self::default()
        }
    }

    pub(crate) fn clear(&mut self) {
        self.records.clear();
        self.logs.clear();
        self.unknown = None;
    }

    /// Queues a diagnostic at an [`alpha2_plugin_abi::log_level`] for when the step returns.
    pub fn log(&mut self, level: u32, message: &str) {
        self.logs.push((level, message.to_owned()));
    }

    fn index(&mut self, output: &str) -> Option<u16> {
        let index = self
            .outputs
            .iter()
            .position(|name| name == output)
            .and_then(|index| u16::try_from(index).ok());
        if index.is_none() && self.unknown.is_none() {
            self.unknown = Some(output.to_owned());
        }
        index
    }

    /// A sample of a `points`, `scalars` or `similarity` output: one value per channel component,
    /// `None` for a channel lost at `time`.
    pub fn sample(&mut self, output: &str, time: i64, values: &[Option<f32>]) {
        if let Some(output) = self.index(output) {
            let values = values.to_vec();
            encode(
                &Record::Sample {
                    output,
                    time,
                    values,
                },
                &mut self.records,
            );
        }
    }

    /// A word of a `words` output.
    pub fn word(&mut self, output: &str, start: i64, end: i64, text: &str, speaker: Option<&str>) {
        if let Some(output) = self.index(output) {
            let record = Record::Word {
                output,
                start,
                end,
                text: text.to_owned(),
                speaker: speaker.map(str::to_owned),
            };
            encode(&record, &mut self.records);
        }
    }

    /// An interval of an `intervals` output.
    pub fn interval(
        &mut self,
        output: &str,
        start: i64,
        end: i64,
        label: Option<&str>,
        score: Option<f32>,
    ) {
        if let Some(output) = self.index(output) {
            let record = Record::Interval {
                output,
                start,
                end,
                label: label.map(str::to_owned),
                score,
            };
            encode(&record, &mut self.records);
        }
    }

    /// One planar block of an `audio` output (`channels` planes of `samples.len() / channels`
    /// frames).
    ///
    /// Samples must lie inside the request range at `rate` (and in a pass, not past the delivered
    /// end). Derived WAV files begin at the request range start.
    ///
    /// # Panics
    /// When `channels` is zero, `samples.len()` is not a multiple of `channels`, or the frame
    /// count overflows `u32`.
    pub fn audio_block(
        &mut self,
        output: &str,
        start_sample: i64,
        rate: u32,
        channels: u32,
        samples: &[f32],
    ) {
        assert!(channels > 0, "audio block channels must be nonzero");
        let ch = channels as usize;
        assert!(
            samples.len().is_multiple_of(ch),
            "audio block sample count must be a multiple of channels"
        );
        let frames = u32::try_from(samples.len() / ch).expect("audio block frames overflow u32");
        if let Some(output) = self.index(output) {
            encode(
                &Record::AudioBlock {
                    output,
                    start_sample,
                    frames,
                    rate,
                    channels,
                    samples: samples.to_vec(),
                },
                &mut self.records,
            );
        }
    }

    /// One full-range `luma8` frame of a `video_matte` output (`width * height` tightly packed
    /// bytes, rows top first).
    ///
    /// `width` and `height` must be even and non-zero. Derived mattes are positioned from the
    /// request range start.
    ///
    /// # Panics
    /// When `luma.len()` is not `width * height`.
    pub fn mask_frame(&mut self, output: &str, time: i64, width: u32, height: u32, luma: &[u8]) {
        let expected = u64::from(width) * u64::from(height);
        assert_eq!(
            u64::try_from(luma.len()).ok(),
            Some(expected),
            "mask frame luma length must equal width * height"
        );
        if let Some(output) = self.index(output) {
            encode(
                &Record::MaskFrame {
                    output,
                    time,
                    width,
                    height,
                    format: mask_format::LUMA8,
                    data: luma.to_vec(),
                },
                &mut self.records,
            );
        }
    }
}
