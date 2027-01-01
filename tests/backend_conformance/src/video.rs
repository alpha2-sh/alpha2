//! Video seek exactness and frame metadata.

use super::*;

fn seek_pts(decoder: &mut dyn VideoDecoder, ticks: i64, generation: u64) -> Result<i64, String> {
    let cancel = CancelToken::default();
    match decoder
        .seek(request(MediaTime::from_ticks(ticks), generation), &cancel)
        .map_err(|error| format!("seek {ticks}: {error}"))?
        .event
    {
        DecodeEvent::Video(frame) => Ok(frame.pts.ticks()),
        event => Err(format!("seek {ticks}: {event:?}")),
    }
}

fn presented_ticks(backend: &dyn Backend, name: &str) -> Result<Option<Vec<i64>>, String> {
    let Some(mut decoder) = video_or_refusal(backend, name)? else {
        return Ok(None);
    };
    let cancel = CancelToken::default();
    let mut presented = Vec::new();
    loop {
        match decoder
            .decode_next(&cancel)
            .map_err(|error| format!("{name}: {error}"))?
        {
            DecodeEvent::Video(frame) => presented.push(frame.pts.ticks()),
            DecodeEvent::EndOfStream => break,
            DecodeEvent::Retry => {}
            event @ DecodeEvent::Audio(_) => return Err(format!("{name}: unexpected {event:?}")),
        }
    }
    Ok(Some(presented))
}

/// Between frames a seek answers with the earlier one without consuming the next.
///
/// # Errors
/// What differed.
pub fn video_seek_shows_the_presented_frame_and_keeps_the_next(backend: &dyn Backend) -> Outcome {
    // vfr.mp4 presents frames at 0, 4000, 12000, 24000 and 40000 ticks.
    let Some(mut decoder) = video_or_refusal(backend, "vfr.mp4")? else {
        return Ok(());
    };
    let slack = decoder.presentation_slack().ticks();
    let cancel = CancelToken::default();
    let mut seek = |ticks: i64| -> Result<(i64, i64), String> {
        let shown = seek_pts(&mut *decoder, ticks, 1)?;
        let DecodeEvent::Video(next) = decoder
            .decode_next(&cancel)
            .map_err(|error| error.to_string())?
        else {
            return Err("no frame after the seek".into());
        };
        Ok((shown, next.pts.ticks()))
    };
    let mut failures = Failures::default();
    for (ticks, expected) in [
        (18_000, (12_000, 24_000)),
        (12_000, (12_000, 24_000)),
        (12_000 - slack, (12_000, 24_000)),
        (12_000 - slack - 1, (4_000, 12_000)),
        (0, (0, 4_000)),
    ] {
        let answer = seek(ticks);
        failures.check(answer == Ok(expected), || {
            format!("vfr.mp4 seek {ticks}: {answer:?}, expected {expected:?}")
        });
    }
    failures.outcome()
}

/// A seek to a project frame's start at the source's own rate returns that frame though its
/// timestamp is a few ticks later (1/90000 at 90 fps, or Matroska milliseconds at 29.97 fps).
///
/// # Errors
/// What differed.
pub fn video_seek_to_a_frame_start_at_the_source_rate(backend: &dyn Backend) -> Outcome {
    let mut failures = Failures::default();
    for (name, num, den) in [
        ("frame-index-90fps.mov", 90, 1),
        ("frame-index-2997.mkv", 30_000, 1_001),
    ] {
        let rate = FrameRate::new(num, den).expect("rate");
        let Some(presented) = presented_ticks(backend, name)? else {
            continue;
        };
        failures.check(presented.len() == 30, || {
            format!("{name}: {} frames, not 30", presented.len())
        });
        let Some(mut decoder) = video_or_refusal(backend, name)? else {
            continue;
        };
        let mut answered = Vec::new();
        for index in (0..30_i64).rev() {
            let time = rate.frame_start(index).expect("frame start");
            let pts = seek_pts(&mut *decoder, time.ticks(), index.unsigned_abs())?;
            answered.push(presented.iter().position(|&shown| shown == pts));
        }
        let expected = (0..30).rev().map(Some).collect::<Vec<_>>();
        failures.check(answered == expected, || {
            format!("{name}: answered {answered:?}")
        });
    }
    failures.outcome()
}

/// Every seek answers with the frame a linear decode presents at the time plus the slack, across
/// MPEG-TS keyframe flags, open GOPs, millisecond rounding, AVI indexes and variable rates.
///
/// # Errors
/// What differed.
pub fn video_seek_matches_a_linear_decode(backend: &dyn Backend) -> Outcome {
    let mut failures = Failures::default();
    for name in [
        "h264-bt709-copy.mp4",
        "h264-bt709-copy.ts",
        "h264-bt709-copy.mkv",
        "long-gop.mp4",
        "odd-dimensions.avi",
        "vfr.mp4",
        "hevc-open-gop.mp4",
    ] {
        let Some(presented) = presented_ticks(backend, name)? else {
            continue;
        };
        if presented.is_empty() || !presented.windows(2).all(|pair| pair[0] < pair[1]) {
            failures.check(false, || format!("{name}: presented {presented:?}"));
            continue;
        }
        let first = presented[0];
        let last = presented[presented.len() - 1];
        let Some(mut decoder) = video_or_refusal(backend, name)? else {
            continue;
        };
        let slack = decoder.presentation_slack().ticks();
        let mut targets = vec![0, first - 1];
        targets.extend(presented.iter().flat_map(|&pts| {
            [
                pts - slack - 1,
                pts - slack,
                pts - 1,
                pts,
                pts + 1,
                pts + 2_000,
            ]
        }));
        targets.push(last + 120_000);
        let reversed = targets.iter().rev().copied().collect::<Vec<_>>();
        targets.extend(reversed);
        let mut wrong = Vec::new();
        for (generation, &target) in (0_u64..).zip(&targets) {
            let deadline = target + slack;
            let expected = presented
                .iter()
                .rev()
                .find(|&&pts| pts <= deadline)
                .copied()
                .unwrap_or(first);
            let answer = seek_pts(&mut *decoder, target, generation);
            if answer != Ok(expected) {
                wrong.push(format!("{target}: {answer:?} not {expected}"));
            }
        }
        failures.check(wrong.is_empty(), || {
            format!(
                "{name}: {} of {} seeks answered another frame: {wrong:?}",
                wrong.len(),
                targets.len()
            )
        });
    }
    failures.outcome()
}

fn linear_pictures(decoder: &mut dyn VideoDecoder, name: &str) -> Result<Vec<(i64, u64)>, String> {
    let cancel = CancelToken::default();
    let mut pictures = Vec::new();
    loop {
        match decoder
            .decode_next(&cancel)
            .map_err(|error| format!("{name}: {error}"))?
        {
            DecodeEvent::Video(frame) => pictures.push((frame.pts.ticks(), picture_digest(&frame))),
            DecodeEvent::EndOfStream => return Ok(pictures),
            DecodeEvent::Retry => {}
            event @ DecodeEvent::Audio(_) => return Err(format!("{name}: unexpected {event:?}")),
        }
    }
}

/// An MP4 edit list of two media ranges shows the frames inside them, one after the other, and
/// none of the frames before, between or after them that their pictures are decoded from; a seek
/// into either edit answers with its frame and goes on as a linear decode does.
///
/// # Errors
/// What differed.
pub fn video_edit_lists_show_only_the_frames_inside_the_edits(backend: &dyn Backend) -> Outcome {
    // FFmpeg times the second edit from its first packet in decode order, a frame after the first
    // edit ends: frames 2-16 of h264-bt709-copy.mp4 at 0, then frames 33-47 at 64000 ticks.
    let Some(mut source) = video_or_refusal(backend, "h264-bt709-copy.mp4")? else {
        return Ok(());
    };
    let source = linear_pictures(&mut *source, "h264-bt709-copy.mp4")?;
    if source.len() != 60 {
        return Err(format!(
            "h264-bt709-copy.mp4: {} frames, not 60",
            source.len()
        ));
    }
    let expected = (2..17)
        .zip(0_i64..)
        .chain((33..48).zip(16_i64..))
        .map(|(frame, at)| (at * 4_000, source[frame].1))
        .collect::<Vec<_>>();
    let name = "h264-two-edits.mp4";
    let Some(mut decoder) = video_or_refusal(backend, name)? else {
        return Ok(());
    };
    let mut failures = Failures::default();
    let linear = linear_pictures(&mut *decoder, name)?;
    failures.check(linear == expected, || {
        format!("{name}: a linear decode shows {linear:?}, not {expected:?}")
    });
    let cancel = CancelToken::default();
    for (generation, index) in (0_u64..).zip([13_usize, 14, 15, 20]) {
        let target = expected[index].0;
        let answered =
            match decoder.seek(request(MediaTime::from_ticks(target), generation), &cancel) {
                Ok(answer) => match answer.event {
                    DecodeEvent::Video(frame) => Some((frame.pts.ticks(), picture_digest(&frame))),
                    _ => None,
                },
                Err(error) => {
                    failures.check(false, || format!("{name}: seek {target}: {error}"));
                    continue;
                }
            };
        let rest = linear_pictures(&mut *decoder, name)?;
        failures.check(
            answered == Some(expected[index]) && rest == expected[index + 1..],
            || {
                format!(
                    "{name}: seek {target}: answered {answered:?} then {rest:?}, not {:?} then {:?}",
                    expected[index],
                    &expected[index + 1..]
                )
            },
        );
    }
    failures.outcome()
}

fn picture_digest(frame: &DecodedVideoFrame) -> u64 {
    use std::hash::{Hash, Hasher};
    let (sample_bytes, interleaved) = match frame.pixel_format {
        PixelFormat::Yuv(yuv) => (
            if yuv.bit_depth > 8 { 2 } else { 1 },
            yuv.interleaved_chroma,
        ),
        PixelFormat::Rgba8 | PixelFormat::Rgba8Premultiplied => (4, false),
        _ => (8, false),
    };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for (index, plane) in frame.planes.iter().enumerate() {
        let positions = if interleaved && index > 0 { 2 } else { 1 };
        let used = plane.width as usize * positions * sample_bytes;
        let rows = plane.bytes.chunks(plane.stride.max(1) as usize);
        for row in rows.take(plane.height as usize) {
            row[..used.min(row.len())].hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn sync_sample_ticks(path: &Path) -> Result<Vec<i64>, String> {
    use alpha2_container::{TrackKind, default_track};
    let mut reader = alpha2_container::open(path).map_err(|error| error.to_string())?;
    let index = default_track(reader.tracks(), TrackKind::Video).ok_or("no video track")?;
    let track = reader.tracks()[index].clone();
    let timescale = i128::from(track.timescale.max(1));
    let mut ticks = Vec::new();
    while let Some(packet) = reader
        .next_packet(track.id)
        .map_err(|error| error.to_string())?
    {
        if packet.keyframe {
            let scaled = i128::from(packet.pts) * i128::from(alpha2_time::TICKS_PER_SECOND);
            let rounded_up = (scaled + timescale - 1).div_euclid(timescale);
            ticks.push(i64::try_from(rounded_up).map_err(|error| error.to_string())?);
        }
    }
    ticks.sort_unstable();
    Ok(ticks)
}

/// A seek to each sync sample of the video at `path` answers with the frame a linear decode
/// presents there, pixel for pixel.
///
/// # Errors
/// What differed, or why the file did not decode.
pub fn sync_samples_decode_exactly(backend: &dyn Backend, path: &Path) -> Outcome {
    let shown = path.display();
    let open = || {
        backend
            .open_video(path)
            .map_err(|error| format!("{shown}: {error}"))
    };
    let cancel = CancelToken::default();
    let mut decoder = open()?;
    let mut linear = Vec::new();
    loop {
        match decoder
            .decode_next(&cancel)
            .map_err(|error| format!("{shown}: {error}"))?
        {
            DecodeEvent::Video(frame) => linear.push((frame.pts.ticks(), picture_digest(&frame))),
            DecodeEvent::EndOfStream => break,
            DecodeEvent::Retry => {}
            event @ DecodeEvent::Audio(_) => return Err(format!("{shown}: unexpected {event:?}")),
        }
    }
    let mut decoder = open()?;
    let slack = decoder.presentation_slack().ticks();
    let mut failures = Failures::default();
    let targets = sync_sample_ticks(path).map_err(|error| format!("{shown}: {error}"))?;
    failures.check(targets.len() > 1, || {
        format!("{shown}: sync samples at {targets:?}")
    });
    for (generation, &target) in (0_u64..).zip(targets.iter().rev()) {
        let expected = linear.iter().rev().find(|(pts, _)| *pts <= target + slack);
        let answer = match decoder.seek(request(MediaTime::from_ticks(target), generation), &cancel)
        {
            Ok(answer) => answer.event,
            Err(error) => {
                failures.check(false, || format!("{shown}: seek {target}: {error}"));
                continue;
            }
        };
        let answered = match answer {
            DecodeEvent::Video(frame) => Some((frame.pts.ticks(), picture_digest(&frame))),
            _ => None,
        };
        failures.check(answered.as_ref() == expected, || {
            format!("{shown}: seek {target}: answered {answered:?}, a linear decode {expected:?}")
        });
    }
    failures.outcome()
}

/// Under the strict policy a file that ends at 6 of its 10 seconds ends the picture decode with an
/// error, wherever the cut lies.
///
/// # Errors
/// The files whose decode ended as if they were whole.
pub fn video_of_a_cut_off_file_fails_a_strict_decode(backend: &dyn Backend) -> Outcome {
    let mut failures = Failures::default();
    let cancel = CancelToken::default();
    for file in [
        "h264-cut-inside-a-picture.mov",
        "h264-cut-between-pictures.mov",
        "h264-cut-inside-a-picture.mkv",
    ] {
        let Some(mut decoder) = video_or_refusal(backend, file)? else {
            continue;
        };
        let mut given = 0;
        let failed = loop {
            match decoder.decode_next(&cancel) {
                Ok(DecodeEvent::Video(_)) => given += 1,
                Ok(DecodeEvent::EndOfStream) => break false,
                Ok(_) => {}
                Err(_) => break true,
            }
        };
        failures.check(failed && given > 0, || {
            format!("{file}: gave {given} and ended with an error: {failed}")
        });
    }
    failures.outcome()
}

fn pictures_of_the_parts(
    backend: &dyn Backend,
    name: &str,
) -> Result<Option<Vec<(i64, u64)>>, String> {
    let mut pictures = Vec::new();
    for (part, start) in [("first", 0), ("second", alpha2_time::TICKS_PER_SECOND)] {
        let file = format!("{name}-{part}.mp4");
        let Some(mut decoder) = video_or_refusal(backend, &file)? else {
            return Ok(None);
        };
        let shown = linear_pictures(&mut *decoder, &file)?;
        if shown.len() != 30 {
            return Err(format!("{file}: {} frames, not 30", shown.len()));
        }
        pictures.extend(shown.into_iter().map(|(pts, digest)| (pts + start, digest)));
    }
    Ok(Some(pictures))
}

const JOINED: [(&str, &str); 3] = [
    ("h264-two-parts", "h264-two-parts.mp4"),
    ("h264-two-parts", "h264-two-parts-in-band.mp4"),
    ("hevc-two-parts", "hevc-two-parts.mp4"),
];

/// A file joined without encoding from two parts with other parameter sets shows both parts as
/// their own files show them.
///
/// # Errors
/// What differed.
pub fn video_joined_parts_decode_as_the_parts(backend: &dyn Backend) -> Outcome {
    let mut failures = Failures::default();
    for (name, file) in JOINED {
        let Some(expected) = pictures_of_the_parts(backend, name)? else {
            continue;
        };
        let Some(mut decoder) = video_or_refusal(backend, file)? else {
            continue;
        };
        let cancel = CancelToken::default();
        let (mut shown, mut end) = (Vec::new(), "the end".to_owned());
        loop {
            match decoder.decode_next(&cancel) {
                Ok(DecodeEvent::Video(frame)) => {
                    shown.push((frame.pts.ticks(), picture_digest(&frame)));
                }
                Ok(DecodeEvent::Retry) => {}
                Ok(DecodeEvent::EndOfStream) => break,
                Ok(event) => return Err(format!("{file}: unexpected {event:?}")),
                Err(error) => {
                    end = error.to_string();
                    break;
                }
            }
        }
        let right = |from: usize| {
            expected[from..from + 30]
                .iter()
                .filter(|picture| shown.contains(picture))
                .count()
        };
        let (first, second) = (right(0), right(30));
        failures.check(first == 30 && second == 30 && shown.len() == 60, || {
            format!(
                "{file}: {} frames up to {end:?}; right are {first} of 30 of the first part and \
                 {second} of 30 of the second",
                shown.len()
            )
        });
    }
    failures.outcome()
}

/// A seek into either part of such a file, on a decoder that has shown nothing yet or the other
/// part, shows the part's picture.
///
/// # Errors
/// What differed.
pub fn video_seek_into_a_joined_part_shows_its_picture(backend: &dyn Backend) -> Outcome {
    let mut failures = Failures::default();
    let cancel = CancelToken::default();
    for (name, file) in JOINED {
        let Some(expected) = pictures_of_the_parts(backend, name)? else {
            continue;
        };
        for targets in [[45, 15, 45], [15, 45, 15]] {
            let Some(mut decoder) = video_or_refusal(backend, file)? else {
                continue;
            };
            for (generation, frame) in (0_u64..).zip(targets) {
                let (target, _) = expected[frame];
                let shown = match decoder
                    .seek(request(MediaTime::from_ticks(target), generation), &cancel)
                {
                    Ok(answer) => match answer.event {
                        DecodeEvent::Video(frame) => {
                            Ok((frame.pts.ticks(), picture_digest(&frame)))
                        }
                        event => Err(format!("{event:?}")),
                    },
                    Err(error) => Err(error.to_string()),
                };
                failures.check(shown.as_ref() == Ok(&expected[frame]), || {
                    format!(
                        "{file}: seeks to frames {targets:?}, number {generation}: {shown:?}, not \
                         {:?}",
                        expected[frame]
                    )
                });
            }
        }
    }
    failures.outcome()
}

/// The pictures of a file whose record lists the parameter sets of another video first have the size
/// and shape of their own.
///
/// # Errors
/// What differed.
pub fn video_uses_the_parameter_sets_its_pictures_name(backend: &dyn Backend) -> Outcome {
    let mut failures = Failures::default();
    for name in ["h264-two-sps.mp4", "hevc-two-sps.mp4"] {
        let Some(mut decoder) = video_or_refusal(backend, name)? else {
            continue;
        };
        for index in 0..15 {
            let seen = first_frame(&mut *decoder).map(|frame| {
                let (rect, aspect) = (frame.visible_rect, frame.sample_aspect_ratio);
                (rect.width, rect.height, aspect.num, aspect.den)
            });
            failures.check(matches!(seen, Ok((128, 90, 4, 3))), || {
                format!("{name}: picture {index} is {seen:?}")
            });
        }
    }
    failures.outcome()
}

const CROP_BEGINS_MIDWAY: [(&str, &str); 2] = [
    ("h264-two-parts", "h264-two-parts-crop-in-band.mp4"),
    ("hevc-two-parts", "hevc-two-parts-crop-in-band.mp4"),
];

type TimeSizeAndHash = (i64, (u32, u32), Option<u64>);

fn shown(frame: &DecodedVideoFrame, cropped_columns: u32) -> TimeSizeAndHash {
    let mut frame = frame.clone();
    frame.visible_rect.x += cropped_columns;
    frame.visible_rect.width -= cropped_columns;
    let rect = frame.visible_rect;
    let hash = visible_samples_hash(&frame, FNV_OFFSET);
    (frame.pts.ticks(), (rect.width, rect.height), hash)
}

fn shown_by_the_parts(
    backend: &dyn Backend,
    name: &str,
) -> Result<Option<Vec<TimeSizeAndHash>>, String> {
    let mut pictures = Vec::new();
    for (part, start, cropped_columns) in [
        ("first", MediaTime::ZERO, 0),
        (
            "second",
            MediaTime::from_ticks(alpha2_time::TICKS_PER_SECOND),
            8,
        ),
    ] {
        let file = format!("{name}-{part}.mp4");
        let Some(mut decoder) = video_or_refusal(backend, &file)? else {
            return Ok(None);
        };
        for _ in 0..30 {
            let (pts, size, hash) = shown(&first_frame(&mut *decoder)?, cropped_columns);
            pictures.push((pts + start.ticks(), size, hash));
        }
    }
    Ok(Some(pictures))
}

/// A file of one sample description whose second part's keyframe carries an SPS that crops 8
/// columns off the left shows each part in its own window, played through and after seeks.
///
/// # Errors
/// What differed.
pub fn video_a_crop_that_begins_midway_starts_with_its_picture(backend: &dyn Backend) -> Outcome {
    let mut failures = Failures::default();
    let cancel = CancelToken::default();
    for (name, file) in CROP_BEGINS_MIDWAY {
        let Some(expected) = shown_by_the_parts(backend, name)? else {
            continue;
        };
        let Some(mut decoder) = video_or_refusal(backend, file)? else {
            continue;
        };
        let mut wrong = Vec::new();
        for (index, expected) in expected.iter().enumerate() {
            match first_frame(&mut *decoder) {
                Ok(frame) => {
                    let (time, size, hash) = shown(&frame, 0);
                    if (time, size, hash) != *expected {
                        wrong.push((index, Ok((time, size))));
                    }
                }
                Err(error) => {
                    wrong.push((index, Err(error)));
                    break;
                }
            }
        }
        failures.check(wrong.is_empty(), || {
            format!(
                "{file} played through: {} of {} pictures are wrong, from {:?} to {:?}",
                wrong.len(),
                expected.len(),
                wrong[0],
                wrong[wrong.len() - 1]
            )
        });
        for targets in [&[35][..], &[5, 35, 29, 30, 59, 5]] {
            let Some(mut decoder) = video_or_refusal(backend, file)? else {
                continue;
            };
            for (generation, index) in (0_u64..).zip(targets) {
                let time = MediaTime::from_ticks(expected[*index].0);
                let seen = match decoder.seek(request(time, generation), &cancel) {
                    Ok(answer) => match answer.event {
                        DecodeEvent::Video(frame) => Ok(shown(&frame, 0)),
                        event => Err(format!("{event:?}")),
                    },
                    Err(error) => Err(error.to_string()),
                };
                failures.check(seen.as_ref() == Ok(&expected[*index]), || {
                    format!(
                        "{file}: seeks to pictures {targets:?}, number {generation}: {seen:?}, not \
                         {:?}",
                        expected[*index]
                    )
                });
            }
        }
    }
    failures.outcome()
}

/// Every sync sample of an open GOP file starts a decode that shows the frame a linear decode
/// shows there, pixel for pixel.
///
/// # Errors
/// What differed.
pub fn video_every_sync_sample_starts_an_exact_decode(backend: &dyn Backend) -> Outcome {
    let mut failures = Failures::default();
    for name in ["hevc-open-gop.mp4"] {
        if video_or_refusal(backend, name)?.is_none() {
            continue;
        }
        let outcome = sync_samples_decode_exactly(backend, &corpus(name));
        failures.check(outcome.is_ok(), || format!("{outcome:?}"));
    }
    failures.outcome()
}

/// The checked-in corpus opens and decodes, with the rotation, size and color its streams declare.
///
/// # Errors
/// What differed.
pub fn video_corpus_decodes_with_its_metadata(backend: &dyn Backend) -> Outcome {
    let mut failures = Failures::default();
    for name in [
        "cfr-bt709-limited.mp4",
        "vfr.mp4",
        "long-gop.mp4",
        "edit-list.mp4",
        "rotation.mp4",
        "video-only.mp4",
        "odd-dimensions.avi",
        "bt601-full.mp4",
        "missing-color-metadata.mp4",
    ] {
        let Some(mut decoder) = video_or_refusal(backend, name)? else {
            continue;
        };
        failures.check(video_stream(&*decoder).is_some(), || {
            format!("{name}: no video stream")
        });
        let frame = first_frame(&mut *decoder);
        failures.check(frame.is_ok(), || format!("{name}: {frame:?}"));
        let stream = video_stream(&*decoder).cloned();
        match name {
            // `-display_rotation 90` is counter-clockwise: shown turned a quarter clockwise.
            "rotation.mp4" => failures.check(
                stream
                    .as_ref()
                    .is_some_and(|stream| stream.orientation.rotation == Rotation::Deg270),
                || format!("{name}: {stream:?}"),
            ),
            "odd-dimensions.avi" => failures.check(
                stream
                    .as_ref()
                    .is_some_and(|stream| stream.dimensions == Some((65, 49))),
                || format!("{name}: {stream:?}"),
            ),
            "bt601-full.mp4" => failures.check(
                stream
                    .as_ref()
                    .and_then(|stream| stream.color)
                    .is_some_and(|color| {
                        color.matrix == ColorMatrix::Bt601 && color.range == ColorRange::Full
                    }),
                || format!("{name}: {stream:?}"),
            ),
            "missing-color-metadata.mp4" => failures.check(
                stream.as_ref().is_some_and(|stream| stream.color.is_none()),
                || format!("{name}: {stream:?}"),
            ),
            _ => {}
        }
    }
    failures.outcome()
}

/// A still is shown as its EXIF orientation says, its stream giving the stored size.
///
/// # Errors
/// What differed.
pub fn video_still_shows_its_exif_orientation(backend: &dyn Backend) -> Outcome {
    let mut failures = Failures::default();
    for value in 1..=8_u16 {
        let name = format!("exif-orientation-{value}.jpg");
        let expected = Orientation::from_exif(value).expect("Exif orientation");
        let Some(mut decoder) = video_or_refusal(backend, &name)? else {
            continue;
        };
        let stored = if expected.rotation.swaps_axes() {
            (48, 64)
        } else {
            (64, 48)
        };
        let stream = video_stream(&*decoder).cloned();
        failures.check(
            stream.as_ref().is_some_and(|stream| {
                stream.orientation == expected && stream.dimensions == Some(stored)
            }),
            || format!("{name}: stream {stream:?}, expected {expected:?} at {stored:?}"),
        );
        let frame = first_frame(&mut *decoder);
        failures.check(
            frame
                .as_ref()
                .is_ok_and(|frame| frame.orientation == expected),
            || {
                format!(
                    "{name}: frame orientation {:?}",
                    frame.map(|f| f.orientation)
                )
            },
        );
    }
    failures.outcome()
}

/// A mirroring display matrix is a mirror plus a rotation; Matroska's projection pose too.
///
/// # Errors
/// What differed.
pub fn video_mirroring_display_matrix(backend: &dyn Backend) -> Outcome {
    let mut failures = Failures::default();
    for (name, rotation) in [
        ("h264-bt709-hflip.mp4", Rotation::Deg0),
        ("h264-bt709-vflip.mp4", Rotation::Deg180),
        ("h264-bt709-transverse.mp4", Rotation::Deg90),
        ("h264-bt709-transverse.mkv", Rotation::Deg90),
    ] {
        let Some(decoder) = video_or_refusal(backend, name)? else {
            continue;
        };
        let expected = Orientation {
            rotation,
            mirror: true,
        };
        let found = video_stream(&*decoder).map(|stream| stream.orientation);
        failures.check(found == Some(expected), || {
            format!("{name}: {found:?}, expected {expected:?}")
        });
    }
    failures.outcome()
}

/// A frame carries the color its stream tags, and none when nothing is tagged.
///
/// # Errors
/// What differed.
pub fn video_frame_color_is_the_streams(backend: &dyn Backend) -> Outcome {
    let mut failures = Failures::default();
    for (name, expected) in [
        ("missing-color-metadata.mp4", None),
        ("cfr-bt709-limited.mp4", Some(ColorMetadata::EXPORT)),
        (
            "av1-pq-untagged.mp4",
            ColorMetadata::from_h273(9, 16, 9, Some(false)),
        ),
        (
            "av1-bt601-full-untagged.mp4",
            ColorMetadata::from_h273(6, 6, 6, Some(true)),
        ),
        (
            "vp9-pq-vpcc.mp4",
            ColorMetadata::from_h273(9, 16, 9, Some(false)),
        ),
        (
            "vp9-bt601-full-untagged.webm",
            ColorMetadata::from_h273(6, 2, 6, Some(true)),
        ),
    ] {
        let Some(mut decoder) = video_or_refusal(backend, name)? else {
            continue;
        };
        let found = first_frame(&mut *decoder).map(|frame| frame.color);
        failures.check(found == Ok(expected), || {
            format!("{name}: {found:?}, expected {expected:?}")
        });
    }
    failures.outcome()
}

/// Each frame carries the chroma siting its stream signals; H.264 without VUI infers left.
///
/// # Errors
/// What differed.
pub fn video_chroma_siting_is_the_streams(backend: &dyn Backend) -> Outcome {
    let mut failures = Failures::default();
    for (name, siting) in [
        ("hdr-pq.mp4", ChromaLocation::Left),
        ("h264-bt709-no-vui.mp4", ChromaLocation::Left),
        ("hdr-pq-topleft.mp4", ChromaLocation::TopLeft),
        ("hevc-topleft.mp4", ChromaLocation::TopLeft),
        ("av1-colocated.mp4", ChromaLocation::TopLeft),
        ("av1.mp4", ChromaLocation::Unspecified),
    ] {
        let Some(mut decoder) = video_or_refusal(backend, name)? else {
            continue;
        };
        let found = first_frame(&mut *decoder).map(|frame| frame.chroma_location);
        failures.check(found == Ok(siting), || {
            format!("{name}: {found:?}, expected {siting:?}")
        });
    }
    failures.outcome()
}

/// A stream whose SPS crops 8 columns off the left shows exactly the 120 columns after them.
///
/// # Errors
/// What differed.
pub fn video_crop_shows_exactly_the_cropped_columns(backend: &dyn Backend) -> Outcome {
    let (Some(mut cropped), Some(mut whole)) = (
        video_or_refusal(backend, "h264-bt709-crop-left.mp4")?,
        video_or_refusal(backend, "h264-bt709-copy.mp4")?,
    ) else {
        return Ok(());
    };
    let mut failures = Failures::default();
    let stream = video_stream(&*cropped).and_then(|stream| stream.dimensions);
    failures.check(stream == Some((120, 96)), || {
        format!("the stream is {stream:?}, not 120x96")
    });
    for index in 0..3 {
        let shown = first_frame(&mut *cropped)?;
        let coded = first_frame(&mut *whole)?;
        let rect = shown.visible_rect;
        if (rect.width, rect.height) != (120, 96) {
            failures.check(false, || format!("frame {index}: {rect:?}"));
            continue;
        }
        failures.check(shown.chroma_location == coded.chroma_location, || {
            format!("frame {index}: chroma siting changed")
        });
        let mut differ = None;
        'components: for (component, step) in [(0_usize, 1_u32), (1, 2), (2, 2)] {
            let rows = coded
                .planes
                .get(component.min(1))
                .map_or(0, |plane| plane.height);
            for row in 0..rows {
                for column in 0..120 / step {
                    let shown_sample = sample(
                        &shown,
                        component,
                        rect.y / step + row,
                        rect.x / step + column,
                    );
                    let coded_sample = sample(&coded, component, row, 8 / step + column);
                    if shown_sample.is_none() || shown_sample != coded_sample {
                        differ = Some(format!("component {component}, row {row}, column {column}"));
                        break 'components;
                    }
                }
            }
        }
        failures.check(differ.is_none(), || {
            format!("frame {index}: {}", differ.unwrap_or_default())
        });
    }
    failures.outcome()
}

/// A file whose record lists no parameter sets decodes, from those its packets repeat, to the
/// pictures of the file whose record has them: size, crop, pixel shape, color and samples.
///
/// # Errors
/// What differed.
pub fn video_parameter_sets_in_the_packets_decode_as_those_in_the_record(
    backend: &dyn Backend,
) -> Outcome {
    let mut failures = Failures::default();
    for codec in ["h264", "hevc"] {
        let complete = format!("{codec}-full-range.mp4");
        let stripped = format!("{codec}-full-range-sets-in-band.mp4");
        let expected = match pictures(backend, &complete) {
            Err(DecodeError::Unsupported(_)) => continue,
            expected => expected.map_err(|error| format!("{complete}: {error}"))?,
        };
        failures.check(expected.len() == 30, || {
            format!("{complete}: {} pictures", expected.len())
        });
        let first = expected.first();
        failures.check(
            first.is_some_and(|first| {
                (first.visible.width, first.visible.height) == (320, 180)
                    && first.sample_aspect_ratio == sar(4, 3)
                    && first
                        .color
                        .is_some_and(|color| color.range == ColorRange::Full)
            }),
            || format!("{complete}: {first:?}"),
        );
        match pictures(backend, &stripped) {
            Ok(found) => failures.check(found == expected, || {
                let differ = expected
                    .iter()
                    .zip(&found)
                    .find(|(expected, found)| expected != found);
                format!("{stripped}: {} pictures, {differ:?}", found.len())
            }),
            Err(error) => failures.check(false, || format!("{stripped}: {error}")),
        }
    }
    failures.outcome()
}

#[derive(Debug, PartialEq)]
struct Picture {
    pts: MediaTime,
    visible: Rect,
    sample_aspect_ratio: SampleAspectRatio,
    chroma_location: ChromaLocation,
    color: Option<ColorMetadata>,
    samples: Option<u64>,
}

fn pictures(backend: &dyn Backend, name: &str) -> Result<Vec<Picture>, DecodeError> {
    let cancel = CancelToken::default();
    let mut decoder = backend.open_video(&corpus(name))?;
    let mut pictures = Vec::new();
    loop {
        match decoder.decode_next(&cancel)? {
            DecodeEvent::Video(frame) => pictures.push(Picture {
                pts: frame.pts,
                visible: frame.visible_rect,
                sample_aspect_ratio: frame.sample_aspect_ratio,
                chroma_location: frame.chroma_location,
                color: frame.color,
                samples: visible_samples_hash(&frame, FNV_OFFSET),
            }),
            DecodeEvent::EndOfStream => return Ok(pictures),
            _ => {}
        }
    }
}

/// VP9 and AV1 decode every frame exactly, also VP9 in `WebM`, which carries no `vpcC` record, and
/// streams whose range only their headers state: both are bit-exact, so the visible samples hash
/// to what the reference decoder gives.
///
/// # Errors
/// What differed.
pub fn video_vp9_and_av1_decode_exactly(backend: &dyn Backend) -> Outcome {
    let mut failures = Failures::default();
    // FNV-1a over each frame's visible Y, then Cb, then Cr samples in raster order, each sample
    // as two little-endian bytes in its low bits, from `FFmpeg`'s `vp9` and `libdav1d` decoders.
    for (name, frames, expected) in [
        ("vp9-128.webm", 30, 0xe9bb_05a8_8ed7_fa22_u64),
        ("vp9.webm", 15, 0x021e_0f29_6677_ac71),
        ("vp9-color.webm", 15, 0xd453_725d_4da1_3f25),
        ("vp9-bt601-full-untagged.webm", 15, 0x8850_36a3_dfbc_ba7a),
        ("vp9-pq-vpcc.mp4", 15, 0xa766_4480_8fcf_125c),
        ("av1-bt601-full-untagged.mp4", 15, 0x6b24_68ba_d20f_7392),
        ("av1-pq-untagged.mp4", 15, 0x5da2_d617_4a9a_bb9a),
    ] {
        let Some(mut decoder) = video_or_refusal(backend, name)? else {
            continue;
        };
        let cancel = CancelToken::default();
        let mut hash = FNV_OFFSET;
        let mut count = 0;
        loop {
            match decoder
                .decode_next(&cancel)
                .map_err(|error| format!("{name}: {error}"))?
            {
                DecodeEvent::Video(frame) => {
                    count += 1;
                    let Some(next) = visible_samples_hash(&frame, hash) else {
                        failures.check(false, || {
                            format!("{name} frame {count}: unreadable {:?}", frame.pixel_format)
                        });
                        break;
                    };
                    hash = next;
                }
                DecodeEvent::EndOfStream => break,
                _ => {}
            }
        }
        failures.check(count == frames, || {
            format!("{name}: {count} frames, not {frames}")
        });
        failures.check(hash == expected, || {
            format!("{name}: samples hash to {hash:#018x}, not {expected:#018x}")
        });
    }
    failures.outcome()
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// Folds the visible samples of `frame` into the FNV-1a `hash`; `None` when a sample is missing.
fn visible_samples_hash(frame: &DecodedVideoFrame, mut hash: u64) -> Option<u64> {
    let PixelFormat::Yuv(format) = frame.pixel_format else {
        return None;
    };
    let rect = frame.visible_rect;
    for component in 0..3 {
        let (shift_x, shift_y) = if component == 0 {
            (0, 0)
        } else {
            (format.chroma_shift_x, format.chroma_shift_y)
        };
        let (x, y) = (rect.x >> shift_x, rect.y >> shift_y);
        let width = (rect.x + rect.width).div_ceil(1 << shift_x) - x;
        let height = (rect.y + rect.height).div_ceil(1 << shift_y) - y;
        for row in y..y + height {
            for column in x..x + width {
                for byte in sample(frame, component, row, column)?.to_le_bytes() {
                    hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
                }
            }
        }
    }
    Some(hash)
}

/// Sample `x` of row `row` of component `component` (Y, U, V) of a YCbCr frame, wherever its
/// layout keeps it.
fn sample(frame: &DecodedVideoFrame, component: usize, row: u32, x: u32) -> Option<u16> {
    let PixelFormat::Yuv(format) = frame.pixel_format else {
        return None;
    };
    let width = if format.bit_depth > 8 { 2 } else { 1 };
    let (plane, index) = if format.interleaved_chroma && component > 0 {
        (1, x as usize * 2 + component - 1)
    } else {
        (component, x as usize)
    };
    let plane = frame.planes.get(plane)?;
    let at = row as usize * plane.stride as usize + index * width;
    let bytes = plane.bytes.get(at..at + width)?;
    Some(if width == 2 {
        let stored = u16::from_le_bytes([bytes[0], bytes[1]]);
        if format.msb_aligned {
            stored >> (16 - format.bit_depth)
        } else {
            stored
        }
    } else {
        u16::from(bytes[0])
    })
}

/// The pixel aspect ratio of each picture is the one its container or bitstream declares, the
/// container winning; a ratio that changes mid-stream changes with its pictures.
///
/// # Errors
/// What differed.
pub fn video_pixel_aspect_is_the_streams(backend: &dyn Backend) -> Outcome {
    let mut failures = Failures::default();
    for (name, early, late) in [
        ("h264-bt709-copy.mp4", sar(1, 1), sar(1, 1)),
        ("h264-bt709-vui-sar.mp4", sar(4, 3), sar(4, 3)),
        ("h264-bt709-vui-sar.ts", sar(4, 3), sar(4, 3)),
        ("h264-bt709-pasp.mp4", sar(4, 3), sar(4, 3)),
        ("h264-bt709-sar-change.ts", sar(4, 3), sar(1, 1)),
    ] {
        let Some(mut decoder) = video_or_refusal(backend, name)? else {
            continue;
        };
        let cancel = CancelToken::default();
        let mut index = 0;
        loop {
            match decoder
                .decode_next(&cancel)
                .map_err(|error| format!("{name}: {error}"))?
            {
                DecodeEvent::Video(frame) => {
                    let expected = if index < 30 { early } else { late };
                    if frame.sample_aspect_ratio != expected && (index == 0 || index == 30) {
                        failures.check(false, || {
                            format!(
                                "{name} from frame {index}: {:?}, expected {expected:?}",
                                frame.sample_aspect_ratio
                            )
                        });
                    }
                    index += 1;
                }
                DecodeEvent::EndOfStream => break,
                _ => {}
            }
        }
        failures.check(index == 60, || format!("{name}: {index} frames, not 60"));
    }
    failures.outcome()
}
