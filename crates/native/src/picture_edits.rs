use std::{
    fs::File,
    io,
    sync::{Arc, Mutex, PoisonError},
};

use alpha2_container::{DemuxError, EditedPicture, PictureEdits, TrackId, picture_edits};
use alpha2_ffmpeg_bridge::{DemuxInput, FragmentTimes, PacketRole, PacketTime};
use alpha2_host_media::remote::SourceLocation;
use alpha2_media::DecodeError;

use crate::decode::read_failure;

pub(crate) fn place_pictures(
    input: &mut DemuxInput,
    source: &SourceLocation,
) -> Result<(), DecodeError> {
    if !input.iformat().name().to_bytes().starts_with(b"mov,") {
        return Ok(());
    }
    let edits = match source {
        SourceLocation::File(path) => File::open(path)
            .map_err(DemuxError::from)
            .and_then(picture_edits),
        SourceLocation::Remote(object) => picture_edits(object.reader()),
    };
    let edits = match edits {
        Ok(Some(edits)) => edits,
        Err(DemuxError::Io(error)) if error.kind() != io::ErrorKind::UnexpectedEof => {
            return Err(read_failure(&error));
        }
        Ok(None) | Err(_) => return Ok(()),
    };
    let streams = edits
        .tracks()
        .iter()
        .filter_map(|track| {
            let stream = input
                .streams()
                .iter()
                .position(|stream| u32::try_from(stream.id) == Ok(track.0))?;
            Some((stream, *track))
        })
        .collect::<Vec<_>>();
    if edits.is_fragmented() {
        let edits = Arc::new(Mutex::new(edits));
        for (stream, track) in streams {
            let edits = Arc::clone(&edits);
            input.retime_fragments(stream, Box::new(TrackFragments { edits, track }));
        }
    } else {
        for (stream, track) in streams {
            let packets = edits.pictures(track).iter().map(packet_time).collect();
            input.retime(stream, packets);
        }
    }
    Ok(())
}

struct TrackFragments {
    edits: Arc<Mutex<PictureEdits>>,
    track: TrackId,
}

impl FragmentTimes for TrackFragments {
    fn at(&mut self, position: i64) -> io::Result<Option<PacketTime>> {
        let Ok(position) = u64::try_from(position) else {
            return Ok(None);
        };
        let mut edits = self.edits.lock().unwrap_or_else(PoisonError::into_inner);
        match edits.picture_at(self.track, position) {
            Ok(picture) => Ok(picture.as_ref().map(packet_time)),
            Err(DemuxError::Io(error)) if error.kind() != io::ErrorKind::UnexpectedEof => {
                Err(error)
            }
            Err(_) => Ok(None),
        }
    }

    fn delay(&self) -> i64 {
        self.edits
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .delay(self.track)
    }
}

fn packet_time(picture: &EditedPicture) -> PacketTime {
    PacketTime {
        position: picture.position.try_into().unwrap_or(i64::MAX),
        demuxed_dts: picture.demuxed_dts,
        demuxed_pts: picture.demuxed_pts,
        keyframe: picture.keyframe,
        dts: picture.dts,
        pts: picture.pts,
        duration: picture.duration,
        role: match (picture.shown, picture.in_gap) {
            (true, _) => PacketRole::Shown,
            (false, false) => PacketRole::Hidden,
            (false, true) => PacketRole::Dropped,
        },
    }
}
