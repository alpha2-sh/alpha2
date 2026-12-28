//! The sound of an export, encoded apart from its pictures: [`SoundLane`] encodes the mix on its
//! caller's thread and hands the packets to the [`EncodeSink`](crate::encode::EncodeSink) through
//! one bounded queue.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use alpha2_container::{Packet, TrackId, TrackInfo};
use alpha2_media::{AudioBlock, AudioBlockSink, CancelToken, EncodeError};

use crate::audio_file::encoded_track;
use crate::audio_frames::EncoderAudioInput;
use crate::encode::{
    AudioEncodeBackend, AudioEncodeConfig, DRAIN_STALL, EncodePoll, EncodedPacket, Stall,
};
use crate::video_stream::Submit;

const CANCEL_LOOK: Duration = Duration::from_millis(100);

const HELD_SOUND: usize = 16 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SoundEnd {
    Finished,
    Failed,
}

#[derive(Default)]
struct Passed {
    track: Option<TrackInfo>,
    packets: VecDeque<Packet>,
    bytes: usize,
    end: Option<SoundEnd>,
    receiver_gone: bool,
}

#[derive(Default)]
pub(crate) struct SoundQueue {
    passed: Mutex<Passed>,
    changed: Condvar,
}

pub(crate) enum NextSound {
    Packet(Packet),
    Later,
    NotYet,
    Ended,
}

impl SoundQueue {
    fn lock(&self) -> MutexGuard<'_, Passed> {
        self.passed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn track(&self) -> Option<TrackInfo> {
        self.lock().track.clone()
    }

    pub(crate) fn end(&self) -> Option<SoundEnd> {
        self.lock().end
    }

    pub(crate) fn next_if(&self, due: impl FnOnce(&Packet) -> bool) -> NextSound {
        let mut passed = self.lock();
        let Some(packet) = passed.packets.front() else {
            return match passed.end {
                Some(SoundEnd::Finished) => NextSound::Ended,
                Some(SoundEnd::Failed) | None => NextSound::NotYet,
            };
        };
        if !due(packet) {
            return NextSound::Later;
        }
        let Some(packet) = passed.packets.pop_front() else {
            return NextSound::NotYet;
        };
        passed.bytes = passed.bytes.saturating_sub(packet.data.len());
        drop(passed);
        self.changed.notify_all();
        NextSound::Packet(packet)
    }

    pub(crate) fn wait_for_more(&self, limit: Duration) {
        let passed = self.lock();
        drop(
            self.changed
                .wait_timeout_while(passed, limit, |passed| {
                    passed.end.is_none() && passed.packets.is_empty()
                })
                .unwrap_or_else(PoisonError::into_inner),
        );
    }

    pub(crate) fn close(&self) {
        self.lock().receiver_gone = true;
        self.changed.notify_all();
    }

    fn publish(&self, track: TrackInfo) {
        self.lock().track = Some(track);
        self.changed.notify_all();
    }

    fn give(&self, packet: Packet, limit: usize, cancel: &CancelToken) -> Result<(), EncodeError> {
        let bytes = packet.data.len();
        let mut passed = self.lock();
        while !passed.receiver_gone
            && !passed.packets.is_empty()
            && passed.bytes.saturating_add(bytes) > limit
        {
            if cancel.is_cancelled() {
                return Err(EncodeError::Cancelled);
            }
            passed = self
                .changed
                .wait_timeout(passed, CANCEL_LOOK)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        if passed.receiver_gone {
            return Err(EncodeError::Adapter(
                "the pictures of the export ended before its sound".into(),
            ));
        }
        passed.bytes += bytes;
        passed.packets.push_back(packet);
        drop(passed);
        self.changed.notify_all();
        Ok(())
    }

    fn end_with(&self, end: SoundEnd) {
        self.lock().end.get_or_insert(end);
        self.changed.notify_all();
    }
}

/// Encodes an export's mix, on whichever thread owns it, for the
/// [`EncodeSink`](crate::encode::EncodeSink) it came with.
///
/// [`AudioBlockSink::finish_audio`] ends the sound. A lane that is aborted or dropped before that
/// fails the sink.
pub struct SoundLane {
    encoder: Box<dyn AudioEncodeBackend>,
    input: EncoderAudioInput,
    config: AudioEncodeConfig,
    submitted: i64,
    received: u64,
    unsettled: VecDeque<EncodedPacket>,
    published: bool,
    finishing: bool,
    queue: Arc<SoundQueue>,
    most_waiting: usize,
    stall_limit: Duration,
}

impl std::fmt::Debug for SoundLane {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SoundLane")
            .field("encoder", &self.encoder.name())
            .finish_non_exhaustive()
    }
}

impl SoundLane {
    pub(crate) fn new(
        encoder: Box<dyn AudioEncodeBackend>,
        config: AudioEncodeConfig,
        queue: Arc<SoundQueue>,
    ) -> Self {
        let input = EncoderAudioInput::new(
            config.project_rate,
            encoder.sample_rate(),
            config.speakers.speakers().len(),
            encoder.frame_size(),
        );
        Self {
            encoder,
            input,
            config,
            submitted: 0,
            received: 0,
            unsettled: VecDeque::new(),
            published: false,
            finishing: false,
            queue,
            most_waiting: HELD_SOUND,
            stall_limit: DRAIN_STALL,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_most_waiting(mut self, bytes: usize) -> Self {
        self.most_waiting = bytes;
        self
    }

    fn submit(
        &mut self,
        frames: Vec<Vec<Vec<f32>>>,
        cancel: &CancelToken,
    ) -> Result<(), EncodeError> {
        for frame in frames {
            let length = i64::try_from(frame.first().map_or(0, Vec::len)).unwrap_or(0);
            let mut stall = Stall::new(self.stall_limit);
            while matches!(self.encoder.submit(self.submitted, &frame)?, Submit::Busy) {
                if cancel.is_cancelled() {
                    return Err(EncodeError::Cancelled);
                }
                let received = self.received;
                self.drain(true, cancel)?;
                if stall.turn(self.received != received) {
                    return Err(EncodeError::Adapter(format!(
                        "the audio encoder accepted no frame for {} s",
                        self.stall_limit.as_secs_f64()
                    )));
                }
            }
            self.submitted += length;
            self.drain(false, cancel)?;
        }
        Ok(())
    }

    fn drain(&mut self, wait: bool, cancel: &CancelToken) -> Result<bool, EncodeError> {
        let drained = loop {
            match self.encoder.receive(wait)? {
                EncodePoll::Packet(packet) => {
                    self.received += 1;
                    self.unsettled.push_back(packet);
                }
                EncodePoll::Pending => break false,
                EncodePoll::Drained => break true,
            }
        };
        self.pass_on(cancel)?;
        Ok(drained)
    }

    fn pass_on(&mut self, cancel: &CancelToken) -> Result<(), EncodeError> {
        if !self.published {
            let Some(private) = self.encoder.codec_private() else {
                return Ok(());
            };
            self.queue
                .publish(encoded_track(self.encoder.as_ref(), &self.config, private));
            self.published = true;
        }
        let priming = i64::from(self.encoder.priming());
        let frame = i64::try_from(self.encoder.frame_size()).unwrap_or(i64::MAX);
        let end = self.submitted;
        while let Some(packet) = self.unsettled.front() {
            let start = packet.pts - priming;
            if !self.finishing && start + frame > end {
                break;
            }
            let Some(packet) = self.unsettled.pop_front() else {
                break;
            };
            if start >= end {
                continue;
            }
            let packet = Packet {
                track: TrackId(0),
                pts: start,
                dts: packet.dts - priming,
                duration: (end - start).clamp(1, frame),
                keyframe: true,
                data: packet.data,
                discard: (0, 0),
                hidden: false,
                description: 0,
            };
            self.queue.give(packet, self.most_waiting, cancel)?;
        }
        Ok(())
    }
}

impl AudioBlockSink for SoundLane {
    fn write_audio(&mut self, block: &AudioBlock, cancel: &CancelToken) -> Result<(), EncodeError> {
        if cancel.is_cancelled() {
            return Err(EncodeError::Cancelled);
        }
        let frames = self.input.push(block)?;
        self.submit(frames, cancel)
    }

    fn finish_audio(&mut self, cancel: &CancelToken) -> Result<(), EncodeError> {
        let tail = self.input.finish();
        self.submit(tail, cancel)?;
        self.encoder.finish_input()?;
        let mut stall = Stall::new(self.stall_limit);
        loop {
            if cancel.is_cancelled() {
                return Err(EncodeError::Cancelled);
            }
            let received = self.received;
            if self.drain(true, cancel)? {
                break;
            }
            if stall.turn(self.received != received) {
                return Err(EncodeError::Adapter(format!(
                    "the audio encoder gave no packet for {} s while draining",
                    self.stall_limit.as_secs_f64()
                )));
            }
        }
        self.finishing = true;
        self.pass_on(cancel)?;
        if !self.published {
            return Err(EncodeError::Adapter(
                "the audio encoder published no configuration".into(),
            ));
        }
        self.queue.end_with(SoundEnd::Finished);
        Ok(())
    }

    fn abort_audio(&mut self) -> Result<(), EncodeError> {
        self.queue.end_with(SoundEnd::Failed);
        Ok(())
    }
}

impl Drop for SoundLane {
    fn drop(&mut self) {
        self.queue.end_with(SoundEnd::Failed);
    }
}
