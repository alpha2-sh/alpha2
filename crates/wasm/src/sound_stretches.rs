//! How a browser places sound whose packet times and sample count disagree, as native hosts do.

use alpha2_audio::{Drift, PlacedSound, Stretches, TimedSound};
use wasm_bindgen::prelude::*;

use crate::resample::{index, number};
use crate::web::invalid_input;

fn planes_of(samples: &[f32], channels: usize) -> Result<Vec<Vec<f32>>, JsValue> {
    let frames = samples.len() / channels;
    if frames * channels != samples.len() {
        return Err(invalid_input(format!(
            "{} samples are not whole planes of {channels} channels",
            samples.len()
        )));
    }
    Ok(samples.chunks(frames.max(1)).map(<[f32]>::to_vec).collect())
}

fn channel_count(channels: u32) -> Result<usize, JsValue> {
    usize::try_from(channels)
        .ok()
        .filter(|channels| *channels > 0)
        .ok_or_else(|| invalid_input("channels must be positive"))
}

/// Sound at its place in the source.
#[wasm_bindgen]
pub struct PlacedStretch {
    at: i64,
    planes: Vec<Vec<f32>>,
}

#[wasm_bindgen]
impl PlacedStretch {
    /// The place of the first sample.
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn at(&self) -> f64 {
        number(self.at)
    }

    /// The samples, one plane after another.
    #[must_use]
    pub fn samples(&self) -> Vec<f32> {
        self.planes.concat()
    }
}

impl From<PlacedSound> for PlacedStretch {
    fn from(sound: PlacedSound) -> Self {
        Self {
            at: sound.at,
            planes: sound.planes,
        }
    }
}

/// Places the sound of a track whose places are uneven (`AudioPlaces.isUneven`).
#[wasm_bindgen]
pub struct SoundStretches {
    stretches: Stretches,
    sample_rate: u32,
    channels: usize,
}

#[wasm_bindgen]
impl SoundStretches {
    /// For `channels` planes at `sampleRate`. Times count samples at that rate.
    ///
    /// # Errors
    /// Rejects zero channels.
    #[wasm_bindgen(constructor)]
    pub fn new(sample_rate: u32, channels: u32) -> Result<Self, JsValue> {
        Ok(Self {
            stretches: Stretches::new((1, i64::from(sample_rate))),
            sample_rate,
            channels: channel_count(channels)?,
        })
    }

    /// Takes the samples of the packet at `time`, one plane after another, and gives the stretch
    /// they complete.
    ///
    /// # Errors
    /// Rejects a time that is not a whole number, and planes of unequal length.
    pub fn push(&mut self, time: f64, samples: &[f32]) -> Result<Option<PlacedStretch>, JsValue> {
        let sound = TimedSound {
            time: index(time, "time")?,
            cut: 0,
            rate: self.sample_rate,
            planes: planes_of(samples, self.channels)?,
            after_damage: false,
        };
        Ok(self.stretches.push(sound).map(PlacedStretch::from))
    }

    /// Gives the last stretch.
    pub fn finish(&mut self) -> Option<PlacedStretch> {
        self.stretches.finish().map(PlacedStretch::from)
    }
}

/// How far a track's packet times have moved from its sample count.
#[wasm_bindgen]
pub struct SoundDrift {
    drift: Drift,
    sample_rate: u32,
}

#[wasm_bindgen]
impl SoundDrift {
    /// For times counted in `1 / timeResolution` seconds of sound at `sampleRate`.
    ///
    /// # Errors
    /// Rejects a time resolution that is not a whole number.
    #[wasm_bindgen(constructor)]
    pub fn new(sample_rate: u32, time_resolution: f64) -> Result<Self, JsValue> {
        let resolution = index(time_resolution, "timeResolution")?;
        Ok(Self {
            drift: Drift::new((1, resolution)),
            sample_rate,
        })
    }

    /// Takes the `frames` samples of the packet at `time`, which its time puts `ahead` samples
    /// after their count, and answers by how many samples `shiftSound` has to move them.
    ///
    /// # Errors
    /// Rejects a position or a time that is not a whole number.
    pub fn due(&mut self, time: f64, ahead: f64, frames: u32) -> Result<f64, JsValue> {
        let (time, ahead) = (index(time, "time")?, index(ahead, "ahead")?);
        let frames = usize::try_from(frames).unwrap_or(usize::MAX);
        Ok(number(self.drift.due(
            time,
            ahead,
            frames,
            self.sample_rate,
        )))
    }

    /// Starts anew, as after a gap.
    pub fn restart(&mut self) {
        self.drift.restart();
    }
}

/// `samples`, one plane of `channels` after another, moved by `by` samples in a 5 ms crossfade at
/// their start: later, and longer by as many, or earlier and shorter.
///
/// # Errors
/// Rejects planes of unequal length or no longer than the distance.
#[wasm_bindgen(js_name = shiftSound)]
pub fn shift_sound(
    samples: &[f32],
    channels: u32,
    by: f64,
    sample_rate: u32,
) -> Result<Vec<f32>, JsValue> {
    let planes = planes_of(samples, channel_count(channels)?)?;
    alpha2_audio::shifted(&planes, index(by, "by")?, sample_rate)
        .map(|planes| planes.concat())
        .ok_or_else(|| invalid_input(format!("the sound is too short to move by {by} samples")))
}
