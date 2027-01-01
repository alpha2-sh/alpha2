use std::{fs::File, io};

use alpha2_container::{
    AudioCodec, AudioTrack, DemuxError, SoundTrack, Source, TrackId, sound_tracks,
};
use alpha2_ffmpeg_bridge::DemuxInput;
use alpha2_host_media::audio_stream::widest_sound;
use alpha2_host_media::remote::SourceLocation;
use alpha2_host_media::video_stream::to_media_time;
use alpha2_media::DecodeError;
use alpha2_time::MediaTime;

use crate::ProbeResult;
use crate::decode::{probe_context, read_failure};

pub(crate) struct JoinedSound {
    pub(crate) stream: usize,
    pub(crate) track: TrackId,
    pub(crate) widest: AudioTrack,
    pub(crate) end: Option<MediaTime>,
}

pub(crate) fn probe_with_joined_sound(
    input: &DemuxInput,
    source: &SourceLocation,
) -> Result<(ProbeResult, Vec<JoinedSound>), DecodeError> {
    let mut probe = probe_context(input, source)?;
    let joined = match joined_sound(input, source) {
        Ok(joined) => joined,
        Err(DemuxError::Io(error)) if error.kind() != io::ErrorKind::UnexpectedEof => {
            return Err(read_failure(&error));
        }
        Err(_) => Vec::new(),
    };
    for sound in &joined {
        if let Some(stream) = probe
            .streams
            .iter_mut()
            .find(|stream| stream.index == sound.stream)
        {
            stream.channels = Some(sound.widest.channels);
            stream.duration = sound.end.or(stream.duration);
            probe.duration = probe.duration.max(sound.end);
        }
    }
    Ok((probe, joined))
}

pub(crate) fn bytes(source: &SourceLocation) -> io::Result<Box<dyn Source>> {
    Ok(match source {
        SourceLocation::File(path) => Box::new(File::open(path)?),
        SourceLocation::Remote(object) => Box::new(object.reader()),
    })
}

fn joined_sound(
    input: &DemuxInput,
    source: &SourceLocation,
) -> Result<Vec<JoinedSound>, DemuxError> {
    match input.iformat().name().to_bytes() {
        b"ogg" => return chained_sound(input, source),
        name if name.starts_with(b"mov,") => {}
        _ => return Ok(Vec::new()),
    }
    let parted = sound_tracks(bytes(source)?)?
        .into_iter()
        .filter(|track| track.formats.len() > 1 || track.edits > 1)
        .collect::<Vec<_>>();
    if parted.is_empty() {
        return Ok(Vec::new());
    }
    let mut reader = alpha2_container::open_source(bytes(source)?)?;
    Ok(parted
        .iter()
        .filter_map(|track| {
            let stream = input
                .streams()
                .iter()
                .position(|stream| u32::try_from(stream.id) == Ok(track.id.0))?;
            let info = reader
                .tracks()
                .iter()
                .find(|info| info.id == track.id)?
                .clone();
            if is_one_format_of_ffmpeg(track, info.audio.as_ref()?) {
                return None;
            }
            Some(JoinedSound {
                stream,
                track: track.id,
                widest: widest_sound(reader.as_mut(), &info)?,
                end: None,
            })
        })
        .collect())
}

fn chained_sound(
    input: &DemuxInput,
    source: &SourceLocation,
) -> Result<Vec<JoinedSound>, DemuxError> {
    let mut sounds = input
        .streams()
        .iter()
        .enumerate()
        .filter(|(_, stream)| stream.codecpar().codec_type().is_audio());
    let (Some((stream, _)), None) = (sounds.next(), sounds.next()) else {
        return Ok(Vec::new());
    };
    let mut reader = alpha2_container::open_source(bytes(source)?)?;
    let track = reader.tracks()[0].clone();
    if reader.descriptions(track.id).len() < 2 {
        return Ok(Vec::new());
    }
    let end = reader.presented_end(track.id)?;
    Ok(widest_sound(reader.as_mut(), &track)
        .map(|widest| JoinedSound {
            stream,
            track: track.id,
            widest,
            end: end.map(|end| to_media_time(end, track.timescale)),
        })
        .into_iter()
        .collect())
}

fn is_one_format_of_ffmpeg(track: &SoundTrack, first: &AudioTrack) -> bool {
    matches!(first.codec, AudioCodec::Other(_))
        && track
            .formats
            .iter()
            .all(|format| *format == track.formats[0])
}
