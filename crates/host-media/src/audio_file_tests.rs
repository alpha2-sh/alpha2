use std::sync::{Arc, Mutex};

use alpha2_container::MuxError;
use bytes::Bytes;

use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
    Track(u32),
    Packet(i64, i64),
    Finished,
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<Event>>>);

impl Log {
    fn push(&self, event: Event) {
        self.0.lock().expect("log").push(event);
    }

    fn events(&self) -> Vec<Event> {
        self.0.lock().expect("log").clone()
    }
}

struct Writer(Log);

impl ContainerWriter for Writer {
    fn add_track(&mut self, track: &TrackInfo) -> Result<TrackId, MuxError> {
        let audio = track.audio.as_ref().expect("an audio track");
        self.0.push(Event::Track(audio.priming));
        Ok(TrackId(1))
    }

    fn write(&mut self, packet: Packet) -> Result<(), MuxError> {
        self.0.push(Event::Packet(packet.pts, packet.duration));
        Ok(())
    }

    fn finish(self: Box<Self>) -> Result<(), MuxError> {
        self.0.push(Event::Finished);
        Ok(())
    }
}

#[derive(Default)]
struct Encoder {
    packets: VecDeque<i64>,
    next: i64,
    ended: bool,
    out: bool,
    no_record: bool,
}

impl AudioEncodeBackend for Encoder {
    fn name(&self) -> &'static str {
        "fake"
    }

    fn sample_rate(&self) -> u32 {
        48_000
    }

    fn frame_size(&self) -> usize {
        1_024
    }

    fn bitrate(&self) -> u32 {
        96_000
    }

    fn submit(&mut self, pts: i64, planes: &[Vec<f32>]) -> Result<Submit, EncodeError> {
        assert_eq!(planes.len(), 2);
        self.packets.push_back(pts);
        self.next = pts + 1_024;
        Ok(Submit::Accepted)
    }

    fn receive(&mut self, _wait: bool) -> Result<EncodePoll, EncodeError> {
        Ok(match self.packets.pop_front() {
            Some(pts) => {
                self.out = true;
                EncodePoll::Packet(EncodedPacket {
                    pts,
                    dts: pts,
                    keyframe: true,
                    data: Bytes::from_static(&[1]),
                })
            }
            None if self.ended => EncodePoll::Drained,
            None => EncodePoll::Pending,
        })
    }

    fn finish_input(&mut self) -> Result<(), EncodeError> {
        for frame in 0..2 {
            self.packets.push_back(self.next + frame * 1_024);
        }
        self.ended = true;
        Ok(())
    }

    fn codec_private(&self) -> Option<Bytes> {
        (self.out && !self.no_record).then(|| Bytes::from_static(&[0x11, 0x90]))
    }

    fn priming(&self) -> u32 {
        1_024
    }
}

fn block(start_sample: i64, frames: usize) -> AudioBlock {
    let ramp = (0..frames)
        .map(|index| f32::from(u16::try_from(index % 100).expect("small")) / 100.0)
        .collect::<Vec<_>>();
    AudioBlock {
        start_sample,
        sample_rate: 48_000,
        speakers: SpeakerLayout::STEREO,
        channels: vec![ramp.clone(), ramp.iter().map(|sample| -sample).collect()],
    }
}

fn encoded(encoder: Encoder, log: &Log) -> AudioFileSink {
    AudioFileSink::new(
        Box::new(Writer(log.clone())),
        AudioFileEncoding::Encoded(
            Box::new(encoder),
            AudioEncodeConfig {
                codec: alpha2_media::AudioCodec::Aac,
                project_rate: 48_000,
                speakers: SpeakerLayout::STEREO,
                bitrate: 96_000,
            },
        ),
        CancelToken::default(),
    )
    .expect("sink")
    .with_stall_limit(Duration::from_millis(50))
}

#[test]
fn an_encoded_file_ends_where_its_input_does() {
    let log = Log::default();
    let mut sink = encoded(Encoder::default(), &log);
    let cancel = CancelToken::default();
    sink.write_audio(&block(0, 2_000), &cancel).expect("block");
    sink.write_audio(&block(2_000, 500), &cancel)
        .expect("block");
    assert_eq!(sink.frames_written(), 2_500);
    assert_eq!(sink.encoder_name(), Some("fake"));
    sink.finish().expect("finish");
    assert_eq!(
        log.events(),
        [
            Event::Track(1_024),
            Event::Packet(-1_024, 1_024),
            Event::Packet(0, 1_024),
            Event::Packet(1_024, 1_024),
            Event::Packet(2_048, 452),
            Event::Finished,
        ]
    );
}

#[test]
fn an_encoder_that_publishes_no_record_fails_the_file() {
    let log = Log::default();
    let mut sink = encoded(
        Encoder {
            no_record: true,
            ..Encoder::default()
        },
        &log,
    );
    sink.write_audio(&block(0, 3_000), &CancelToken::default())
        .expect("block");
    let error = sink.finish().expect_err("no record");
    assert!(error.to_string().contains("no configuration"), "{error}");
    assert!(!log.events().contains(&Event::Finished));
}

#[test]
fn a_pcm_file_holds_its_blocks_as_they_came() {
    let path = std::env::temp_dir().join(format!("alpha2-audio-file-{}.wav", std::process::id()));
    let mut sink = AudioFileSink::new(
        Box::new(alpha2_container::WavWriter::create(
            std::fs::File::create(&path).expect("file"),
        )),
        AudioFileEncoding::Pcm {
            samples: PcmSampleFormat::S16,
            sample_rate: 48_000,
            speakers: SpeakerLayout::STEREO,
        },
        CancelToken::default(),
    )
    .expect("sink");
    assert_eq!(sink.encoder_name(), None);
    let cancel = CancelToken::default();
    let blocks = [block(0, 700), block(700, 300)];
    for block in &blocks {
        sink.write_audio(block, &cancel).expect("block");
    }
    let mut late = block(0, 10);
    late.start_sample = 5;
    assert!(matches!(
        sink.write_audio(&late, &cancel),
        Err(EncodeError::InvalidTimestamp)
    ));
    sink.finish().expect("finish");

    let mut expected = Vec::new();
    for block in &blocks {
        let planes = block.channels.iter().map(Vec::as_slice).collect::<Vec<_>>();
        PcmSampleFormat::S16.interleave(&planes, &[0, 1], planes[0].len(), &mut expected);
    }
    let mut reader = alpha2_container::open(&path).expect("reads");
    let mut read = Vec::new();
    while let Some(packet) = reader.next_packet(TrackId(1)).expect("packet") {
        read.extend_from_slice(&packet.data);
    }
    std::fs::remove_file(&path).expect("cleanup");
    assert_eq!(read, expected);
}
