//! SDK for building `alpha2-plugin/1` extractor and processor plugins (wasm32 or native C-ABI)
//! from one [`Extractor`] or [`Processor`] implementation; see `docs/plugin-abi.md`.
//!
//! ```ignore
//! struct Brightness;
//!
//! impl alpha2_plugin_sdk::Extractor for Brightness {
//!     const DESCRIPTOR: &'static str = include_str!("../descriptor.json");
//!
//!     fn begin(_: &Context, _: &Host) -> Result<Self, Error> {
//!         Ok(Self)
//!     }
//!
//!     fn video(&mut self, frame: &Frame<'_>, out: &mut Emitter) -> Result<(), Error> {
//!         let sum: u64 = frame.data.iter().map(|&v| u64::from(v)).sum();
//!         out.sample("level", frame.time, &[Some(sum as f32 / frame.data.len() as f32 / 255.0)]);
//!         Ok(())
//!     }
//! }
//!
//! alpha2_plugin_sdk::export_extractor!(Brightness);
//! ```
//!
//! Plugins must not depend on NaN bit patterns so the same wasm module produces identical outputs
//! across runtimes.

mod emitter;
mod gpu;
mod runtime;

#[doc(hidden)]
#[cfg(not(target_arch = "wasm32"))]
pub mod native;
#[cfg(all(feature = "testing", not(target_arch = "wasm32")))]
pub mod testing;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
#[doc(hidden)]
#[cfg(target_arch = "wasm32")]
pub mod wasm;

pub use alpha2_plugin_abi as abi;
pub use alpha2_plugin_abi::log_level;
pub use emitter::Emitter;
pub use gpu::{
    AdapterClass, DeviceChoice, ExecutionMode, FallbackRunner, GpuBackend, GpuHints, GpuPreference,
    GpuWorkload, probe_gpu,
};
pub use runtime::Host;
#[doc(hidden)]
pub use runtime::Runtime;

use std::collections::BTreeMap;

use serde::Deserialize;

/// An extractor a plugin provides. Every step but `begin` has a default that does nothing.
pub trait Extractor: Sized + 'static {
    /// The descriptor as JSON, exactly the manifest's `descriptor`.
    const DESCRIPTOR: &'static str;

    /// Starts a run; models and resources load here.
    ///
    /// # Errors
    /// Why the extractor cannot run; the run ends with `EXTRACTOR_FAILED`.
    fn begin(context: &Context, host: &Host) -> Result<Self, Error>;

    /// Starts pass `pass`.
    ///
    /// # Errors
    /// Why the run cannot go on.
    fn pass(&mut self, _pass: u32, _direction: Direction) -> Result<(), Error> {
        Ok(())
    }

    /// One frame.
    ///
    /// # Errors
    /// Why the run cannot go on.
    fn video(&mut self, _frame: &Frame<'_>, _out: &mut Emitter) -> Result<(), Error> {
        Ok(())
    }

    /// One block of audio.
    ///
    /// # Errors
    /// Why the run cannot go on.
    fn audio(&mut self, _block: &Audio<'_>, _out: &mut Emitter) -> Result<(), Error> {
        Ok(())
    }

    /// The end of the run: whole-range work emits here, anywhere in the range.
    ///
    /// # Errors
    /// Why the run cannot finish.
    fn end(&mut self, _out: &mut Emitter) -> Result<(), Error> {
        Ok(())
    }
}

/// A media processor a plugin provides. Every step but `begin` has a default that does nothing.
pub trait Processor: Sized + 'static {
    /// The descriptor as JSON, exactly the manifest's `descriptor`.
    const DESCRIPTOR: &'static str;

    /// Starts a run; models and resources load here.
    ///
    /// # Errors
    /// Why the processor cannot run; the run ends with `EXTRACTOR_FAILED`.
    fn begin(context: &Context, host: &Host) -> Result<Self, Error>;

    /// Starts pass `pass`.
    ///
    /// # Errors
    /// Why the run cannot go on.
    fn pass(&mut self, _pass: u32, _direction: Direction) -> Result<(), Error> {
        Ok(())
    }

    /// One frame.
    ///
    /// # Errors
    /// Why the run cannot go on.
    fn video(&mut self, _frame: &Frame<'_>, _out: &mut Emitter) -> Result<(), Error> {
        Ok(())
    }

    /// One block of audio.
    ///
    /// # Errors
    /// Why the run cannot go on.
    fn audio(&mut self, _block: &Audio<'_>, _out: &mut Emitter) -> Result<(), Error> {
        Ok(())
    }

    /// The end of the run: trailing flush or whole-range work emits here.
    ///
    /// # Errors
    /// Why the run cannot finish.
    fn end(&mut self, _out: &mut Emitter) -> Result<(), Error> {
        Ok(())
    }
}

#[doc(hidden)]
pub struct ProcessorAdapter<P>(P);

impl<P: Processor> Extractor for ProcessorAdapter<P> {
    const DESCRIPTOR: &'static str = P::DESCRIPTOR;

    fn begin(context: &Context, host: &Host) -> Result<Self, Error> {
        P::begin(context, host).map(Self)
    }

    fn pass(&mut self, pass: u32, direction: Direction) -> Result<(), Error> {
        self.0.pass(pass, direction)
    }

    fn video(&mut self, frame: &Frame<'_>, out: &mut Emitter) -> Result<(), Error> {
        self.0.video(frame, out)
    }

    fn audio(&mut self, block: &Audio<'_>, out: &mut Emitter) -> Result<(), Error> {
        self.0.audio(block, out)
    }

    fn end(&mut self, out: &mut Emitter) -> Result<(), Error> {
        self.0.end(out)
    }
}

/// Why a step failed; the host reports it as `EXTRACTOR_FAILED` with this message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(pub String);

impl Error {
    /// Creates an error carrying `message`.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl From<&str> for Error {
    fn from(message: &str) -> Self {
        Self(message.to_owned())
    }
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Self(message)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// Mirrors `alpha2_time::TICKS_PER_SECOND`.
pub const TICKS_PER_SECOND: i64 = 120_000;
/// Mirrors `alpha2_model::MAX_DATA_CHANNELS`.
pub const MAX_DATA_CHANNELS: usize = 64;
/// Mirrors `alpha2_model::MAX_DATA_VALUES`.
pub const MAX_DATA_VALUES: usize = 4_000_000;
/// Mirrors `alpha2_model::MAX_DATA_WORDS`.
pub const MAX_DATA_WORDS: usize = 200_000;
/// Mirrors `alpha2_model::MAX_DATA_INTERVALS`.
pub const MAX_DATA_INTERVALS: usize = 200_000;
/// Mirrors `alpha2_model::MAX_DATA_LABEL_BYTES`.
pub const MAX_DATA_LABEL_BYTES: usize = 256;
/// Mirrors `alpha2_model::MAX_DATA_COORDINATE`.
pub const MAX_DATA_COORDINATE: f32 = 16.0;
/// Mirrors `alpha2_model::MAX_DATA_SCALAR`.
pub const MAX_DATA_SCALAR: f32 = 1e9;
/// Mirrors `alpha2_model::MAX_DATA_ROTATION_DEGREES`.
pub const MAX_DATA_ROTATION_DEGREES: f32 = 36_000.0;
/// Mirrors `alpha2_model::MAX_DATA_SCALE`.
pub const MAX_DATA_SCALE: f32 = 1_000.0;

/// A number param with its default and the inclusive bounds the descriptor declares.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NumberParam {
    /// Its key in `params`.
    pub key: &'static str,
    /// The value when the request leaves it out.
    pub default: f64,
    /// The smallest value taken.
    pub min: f64,
    /// The largest value taken.
    pub max: f64,
}

impl NumberParam {
    /// `given`, or the default when it is `None`.
    ///
    /// # Errors
    /// `given` is not a number from `min` to `max`.
    pub fn value(&self, given: Option<&serde_json::Value>) -> Result<f64, Error> {
        let Some(given) = given else {
            return Ok(self.default);
        };
        given
            .as_f64()
            .filter(|number| (self.min..=self.max).contains(number))
            .ok_or_else(|| {
                Error(format!(
                    "params.{} must be a number from {} to {}",
                    self.key, self.min, self.max
                ))
            })
    }
}

/// What a run reads, as `begin` receives it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Context {
    /// Ticks on the input's clock.
    pub range: Range,
    /// The passes, in order.
    pub passes: Vec<PassSpec>,
    /// `source` or `timeline`.
    pub from: String,
    /// The delivered video, for a video extractor.
    #[serde(default)]
    pub video: Option<VideoContext>,
    /// The delivered audio, for an audio extractor.
    #[serde(default)]
    pub audio: Option<AudioContext>,
    /// The frame rate of timeline video.
    #[serde(default)]
    pub frame_rate: Option<Rate>,
    /// The request's parameters.
    #[serde(default)]
    pub params: serde_json::Map<String, serde_json::Value>,
    /// The filled resource slots by name, with the files and sizes each offers.
    #[serde(default)]
    pub supplied: BTreeMap<String, SuppliedSlot>,
    /// Host GPU policy and detected adapter hints, when supplied.
    #[serde(default)]
    pub gpu: Option<GpuHints>,
    /// Whether the plugin runs in a worker process, whose end fails only this run; false on hosts
    /// older than 0.16.0.
    #[serde(default)]
    pub isolated: bool,
}

impl Context {
    /// Reads optional string `params.device`.
    ///
    /// # Errors
    /// `params.device` is present and not a JSON string.
    pub fn device_param(&self) -> Result<Option<&str>, Error> {
        match self.params.get("device") {
            None => Ok(None),
            Some(serde_json::Value::String(value)) => Ok(Some(value.as_str())),
            Some(other) => Err(Error::new(format!(
                "params.device must be auto, cpu, or gpu, not {other}"
            ))),
        }
    }
    /// The value of each of `params` in order; the request may have no other param.
    ///
    /// # Errors
    /// A param `params` does not list, or a value [`NumberParam::value`] refuses.
    pub fn number_params<const N: usize>(
        &self,
        extractor: &str,
        params: &[NumberParam; N],
    ) -> Result<[f64; N], Error> {
        if let Some(key) = self
            .params
            .keys()
            .find(|key| params.iter().all(|param| param.key != *key))
        {
            return Err(Error(format!("params.{key} is not a param of {extractor}")));
        }
        let mut values = [0.0; N];
        for (value, param) in values.iter_mut().zip(params) {
            *value = param.value(self.params.get(param.key))?;
        }
        Ok(values)
    }
}

/// A filled resource slot.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct SuppliedSlot {
    /// What the caller named.
    pub shape: SlotShape,
    /// Its files in byte order of name: `<slot>` for a file slot, else `<slot>/<relative path>`.
    pub files: Vec<SuppliedFile>,
}

/// What the caller named for a slot.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlotShape {
    /// One file.
    File,
    /// A directory.
    Directory,
}

/// A file a slot offers.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct SuppliedFile {
    /// The resource name to read it by.
    pub name: String,
    /// Its length in bytes.
    pub bytes: u64,
}

/// A time range in ticks.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub struct Range {
    /// Inclusive.
    pub start: i64,
    /// Exclusive.
    pub end: i64,
}

/// One pass of a run.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub struct PassSpec {
    /// Where it starts, in ticks.
    pub start: i64,
    /// Which way it goes.
    pub direction: Direction,
}

/// Which way a pass goes.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Times increase.
    Forward,
    /// Times decrease.
    Backward,
}

/// The delivered video.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct VideoContext {
    /// The longer side of a delivered frame, in pixels.
    pub size: u32,
    /// `rgba8` or `luma8`.
    pub format: String,
}

/// The delivered audio.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct AudioContext {
    /// Samples per second.
    pub rate: u32,
    /// `mono` or `source`.
    pub channels: String,
    /// Frames per block.
    pub block_frames: u32,
}

/// A rational frame rate.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub struct Rate {
    /// Numerator.
    pub num: u32,
    /// Denominator.
    pub den: u32,
}

/// How a frame's bytes are packed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoFormat {
    /// Four bytes a pixel, straight alpha, display-encoded sRGB.
    Rgba8,
    /// One byte a pixel, BT.709 luma.
    Luma8,
}

/// A delivered frame.
#[derive(Clone, Copy, Debug)]
pub struct Frame<'a> {
    /// Presentation time in ticks.
    pub time: i64,
    /// In pixels.
    pub width: u32,
    /// In pixels.
    pub height: u32,
    /// How `data` is packed.
    pub format: VideoFormat,
    /// Rows top first, tightly packed.
    pub data: &'a [u8],
}

/// A delivered block of audio.
#[derive(Clone, Copy, Debug)]
pub struct Audio<'a> {
    /// The tick at or before the first sample.
    pub start: i64,
    /// The first sample's index at `rate` from the clock's zero.
    pub start_sample: i64,
    /// Frames in the block.
    pub frames: u32,
    /// Samples per second.
    pub rate: u32,
    /// Channels in the block.
    pub channels: u32,
    /// Planar, channel after channel.
    pub samples: &'a [f32],
}

#[doc(hidden)]
#[cfg(not(feature = "staticlib-only"))]
#[macro_export]
macro_rules! __export_native_symbol {
    ($table:ident) => {
        /// The plugin's C-ABI function table entry.
        #[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
        #[unsafe(no_mangle)]
        pub extern "C" fn alpha2_plugin_v1() -> *const $crate::abi::PluginV1 {
            ::core::ptr::from_ref($table())
        }
    };
}

#[doc(hidden)]
#[cfg(feature = "staticlib-only")]
#[macro_export]
macro_rules! __export_native_symbol {
    ($table:ident) => {};
}

/// Generates the plugin's exports for `$extractor`: `plugin_table()` and (outside iOS and
/// `staticlib-only`) `alpha2_plugin_v1` on native targets, and `alpha2_*` on wasm32. Use it once
/// per plugin crate.
#[macro_export]
macro_rules! export_extractor {
    ($extractor:ty) => {
        /// The plugin's function table.
        #[cfg(not(target_arch = "wasm32"))]
        #[must_use]
        pub fn plugin_table() -> &'static $crate::abi::PluginV1 {
            static TABLE: $crate::abi::PluginV1 = $crate::native::table::<$extractor>();
            &TABLE
        }

        $crate::__export_native_symbol!(plugin_table);

        #[cfg(target_arch = "wasm32")]
        const _: () = {
            static SLOT: $crate::wasm::Slot<$extractor> = $crate::wasm::Slot::new();

            #[unsafe(no_mangle)]
            extern "C" fn alpha2_abi() -> i32 {
                $crate::wasm::abi()
            }

            #[unsafe(no_mangle)]
            extern "C" fn alpha2_alloc(size: i32, align: i32) -> i32 {
                $crate::wasm::alloc(size, align)
            }

            #[unsafe(no_mangle)]
            extern "C" fn alpha2_free(ptr: i32, size: i32, align: i32) {
                $crate::wasm::free(ptr, size, align);
            }

            #[unsafe(no_mangle)]
            extern "C" fn alpha2_describe() -> i64 {
                $crate::wasm::describe::<$extractor>()
            }

            #[unsafe(no_mangle)]
            extern "C" fn alpha2_begin(ptr: i32, len: i32) -> i32 {
                $crate::wasm::begin(&SLOT, ptr, len)
            }

            #[unsafe(no_mangle)]
            extern "C" fn alpha2_pass(pass: i32, direction: i32) -> i32 {
                $crate::wasm::pass(&SLOT, pass, direction)
            }

            #[unsafe(no_mangle)]
            extern "C" fn alpha2_video(
                time: i64,
                width: i32,
                height: i32,
                format: i32,
                ptr: i32,
                len: i32,
            ) -> i32 {
                $crate::wasm::video(&SLOT, time, width, height, format, ptr, len)
            }

            #[unsafe(no_mangle)]
            extern "C" fn alpha2_audio(
                start: i64,
                start_sample: i64,
                frames: i32,
                rate: i32,
                channels: i32,
                ptr: i32,
                count: i32,
            ) -> i32 {
                $crate::wasm::audio(
                    &SLOT,
                    start,
                    start_sample,
                    frames,
                    rate,
                    channels,
                    ptr,
                    count,
                )
            }

            #[unsafe(no_mangle)]
            extern "C" fn alpha2_end() -> i32 {
                $crate::wasm::end(&SLOT)
            }
        };
    };
}

/// Generates the plugin's exports for `$processor`, reusing the `alpha2-plugin/1` native table
/// and wasm exports. Use it once per plugin crate.
#[macro_export]
macro_rules! export_processor {
    ($processor:ty) => {
        $crate::export_extractor!($crate::ProcessorAdapter<$processor>);
    };
}
