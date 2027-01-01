use alpha2_time::{AudioTimes, MediaTime, ROUNDING_SCAN_BYTES, ROUNDING_SCAN_FRAMES};

use crate::AudioCodec;
use crate::matroska::PacketSamples;

/// An audio track as [`AudioPlaces`] counts its packets.
#[derive(Clone, Copy, Debug)]
pub struct CountedTrack<'a> {
    /// The codec of the packets.
    pub codec: AudioCodec,
    /// What the codec's `codec_private` holds.
    pub config: &'a [u8],
    /// The track's rate; places are samples at it.
    pub sample_rate: u32,
    /// The track's channels.
    pub channels: u32,
    /// The unit of the packets' times, `num / den` seconds.
    pub time_base: (i64, i64),
}

/// Where the first sound decoded after an open or a seek starts, so that a seek gives the samples
/// of a decode from the start ([`AudioTimes`]).
///
/// At the open, packets are pushed while [`Self::scans`] and [`Self::open`] ends the scan. After a
/// seek, [`Self::restart`] and then every packet from there up to the target are pushed when
/// [`Self::reads_to`] says so.
pub struct AudioPlaces {
    counter: Option<PacketSamples>,
    time_base: (i64, i64),
    sample_rate: u32,
    times: AudioTimes,
    packets: Vec<(i64, Option<i64>)>,
    bytes: u64,
}

impl AudioPlaces {
    /// Before the scan of `track`'s first packets.
    #[must_use]
    pub fn new(track: CountedTrack<'_>) -> Self {
        Self {
            counter: PacketSamples::new(track),
            time_base: track.time_base,
            sample_rate: track.sample_rate,
            times: AudioTimes::Exact,
            packets: Vec::new(),
            bytes: 0,
        }
    }

    /// Takes the packet at `time`, in the order of the stream.
    pub fn push(&mut self, time: i64, packet: &[u8]) {
        let samples = self
            .counter
            .as_mut()
            .and_then(|counter| counter.next(packet));
        self.packets.push((time, samples));
        self.bytes = self
            .bytes
            .saturating_add(u64::try_from(packet.len()).unwrap_or(u64::MAX));
    }

    /// Whether another of the first packets would tell more about the stream.
    #[must_use]
    pub fn scans(&mut self) -> bool {
        if self.bytes >= ROUNDING_SCAN_BYTES {
            return false;
        }
        if self.packets.len() < ROUNDING_SCAN_FRAMES {
            return true;
        }
        self.times = self.shown();
        matches!(self.times, AudioTimes::Rounded(_))
            && self.times.seek_reach(MediaTime::ZERO) > self.span()
    }

    /// Ends the scan at the open.
    pub fn open(&mut self) {
        self.times = self.shown();
        self.restart();
    }

    /// Forgets the packets taken, as after a seek.
    pub fn restart(&mut self) {
        self.packets.clear();
        self.bytes = 0;
        if let Some(counter) = &mut self.counter {
            counter.restart();
        }
    }

    /// How much sound before `target` a seek to it has to read to find its place.
    #[must_use]
    pub fn seek_reach(&self, target: MediaTime) -> MediaTime {
        self.times.seek_reach(target)
    }

    /// Whether the sound is placed by stretches ([`AudioTimes::Uneven`]), not by [`Self::place`].
    #[must_use]
    pub const fn is_uneven(&self) -> bool {
        matches!(self.times, AudioTimes::Uneven)
    }

    /// Whether the packets after a seek are still to be pushed up to one at `target`.
    #[must_use]
    pub fn reads_to(&self, target: i64) -> bool {
        self.bytes < ROUNDING_SCAN_BYTES
            && matches!(self.times, AudioTimes::Rounded(_))
            && self.packets.last().is_none_or(|packet| packet.0 < target)
    }

    /// The start of the first `frames` samples decoded after an open or a seek, which the time
    /// `time` puts at sample `at`.
    #[must_use]
    pub fn place(&self, at: i64, frames: i64, time: i64) -> i64 {
        match &self.times {
            AudioTimes::Rounded(rounded) => {
                at.saturating_add(rounded.shift(&self.counted().unwrap_or_default(), time))
            }
            times => times.place(at, frames),
        }
    }

    fn span(&self) -> MediaTime {
        let (num, den) = self.time_base;
        let (Some(first), Some(last)) = (self.packets.first(), self.packets.last()) else {
            return MediaTime::ZERO;
        };
        let units = i128::from(last.0) - i128::from(first.0);
        let ticks = units
            .saturating_mul(i128::from(num) * i128::from(alpha2_time::TICKS_PER_SECOND))
            .checked_div(i128::from(den))
            .unwrap_or(0);
        MediaTime::from_ticks(i64::try_from(ticks).unwrap_or(i64::MAX))
    }

    fn shown(&self) -> AudioTimes {
        let (num, den) = self.time_base;
        if let Some(counted) = self.counted() {
            return AudioTimes::of(&counted, num, den, self.sample_rate);
        }
        let times = self
            .packets
            .iter()
            .map(|packet| packet.0)
            .collect::<Vec<_>>();
        AudioTimes::of_starts(&times, num, den, self.sample_rate)
    }

    fn counted(&self) -> Option<Vec<(i64, i64)>> {
        let known = self.packets.iter().position(|packet| packet.1.is_some())?;
        self.packets[known..]
            .iter()
            .map(|&(time, samples)| Some((time, samples?)))
            .collect()
    }
}
