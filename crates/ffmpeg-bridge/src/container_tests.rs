use super::*;

use alpha2_test_support::corpus;

/// A relative name with a colon is not taken for a protocol.
#[test]
fn a_file_url_is_absolute_and_prefixed() {
    let url = file_url(Path::new("take:1.mov")).expect("a UTF-8 path");
    let text = url.to_str().expect("UTF-8");
    let path = text.strip_prefix("file:").expect("the file protocol");
    assert!(Path::new(path).is_absolute(), "{text}");
    assert!(path.ends_with("take:1.mov"), "{text}");
    assert_eq!(file_url(Path::new("a\0b")).map(|_| ()), Err(PathError::Nul));
}

/// A read that hits the file stops with `AVERROR_EXIT` while the check is true.
#[test]
fn an_interrupt_stops_the_call_that_waits_on_input() {
    let backward = i32::try_from(ffi::AVSEEK_FLAG_BACKWARD).expect("flag fits");
    let mut input = open_input(
        InputLocation::File(&corpus("h264-bt709-copy.mp4")),
        c"mov",
        None,
    )
    .expect("an MP4 opens as mov");
    input.interrupt_when(|| true);
    // Reading through the file outgrows the I/O buffer, so a refill gets interrupted.
    input.seek(-1, 0, backward).expect("seeking reads nothing");
    let stopped = std::iter::from_fn(|| match input.read_packet() {
        Ok(Some(_)) => Some(None),
        Ok(None) => None,
        Err(error) => Some(Some(error)),
    })
    .find_map(|error| error);
    assert_eq!(
        stopped,
        Some(RsmpegError::AVError(ffi::AVERROR_EXIT)),
        "no read that went back to the file was stopped"
    );
    input.interrupt_when(|| false);
    input.seek(-1, 0, backward).expect("seek");
    assert!(input.read_packet().expect("a packet").is_some());
}

#[test]
fn a_seek_after_an_interrupted_read_reads_to_the_end_of_the_file() {
    let backward = i32::try_from(ffi::AVSEEK_FLAG_BACKWARD).expect("flag fits");
    let packets = |input: &mut DemuxInput| {
        std::iter::from_fn(|| input.read_packet().transpose())
            .map(|packet| packet.map(|packet| packet.pts))
            .collect::<Result<Vec<_>, _>>()
    };
    for (name, format) in [
        ("audio-gap.mkv", c"matroska"),
        ("audio-flac-4.0.flac", c"flac"),
        ("h264-bt709-res-change.ts", c"mpegts"),
    ] {
        let mut input = open_input(InputLocation::File(&corpus(name)), format, None)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        input.seek(-1, 0, backward).expect("seek");
        let whole = packets(&mut input).expect("the file reads to its end");
        input.interrupt_when(|| true);
        input.seek(-1, 0, backward).ok();
        let interrupted = packets(&mut input);
        assert_eq!(
            interrupted,
            Err(RsmpegError::AVError(ffi::AVERROR_EXIT)),
            "{name}"
        );
        input.interrupt_when(|| false);
        input.seek(-1, 0, backward).expect("seek");
        assert_eq!(packets(&mut input), Ok(whole), "{name}");
    }
}

/// A JPEG with an Exif segment opens with the JPEG demuxer, not `image2`.
#[test]
fn a_still_opens_with_the_demuxer_its_bytes_name() {
    let input = open_input(
        InputLocation::File(&corpus("exif-orientation-6.jpg")),
        c"png_pipe,jpeg_pipe",
        None,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(input.iformat().name(), c"jpeg_pipe");
    let refused = open_input(
        InputLocation::File(&corpus("exif-orientation-6.jpg")),
        c"png_pipe",
        None,
    )
    .err()
    .expect("a JPEG is not a PNG");
    assert!(
        matches!(&refused, OpenInputError::Refused(name) if name == "jpeg_pipe"),
        "{refused}"
    );
}

#[test]
fn a_container_the_policy_leaves_out_is_refused_by_name() {
    let refused = open_input(
        InputLocation::File(&corpus("h264-long-gop.mp4")),
        c"matroska",
        None,
    )
    .err()
    .expect("an MP4 is not Matroska");
    assert!(
        matches!(&refused, OpenInputError::Refused(name) if name.starts_with("mov,")),
        "{refused}"
    );
}

/// The source containers alpha2 demuxes.
const CONTAINERS: &CStr =
    c"mov,matroska,mpegts,avi,mp3,aac,wav,flac,ogg,png_pipe,jpeg_pipe,webp_pipe,gif";

fn custom<'a>(
    path: &'a Path,
    name: &'a str,
    open: &'a dyn Fn() -> io::Result<Box<dyn InputReader>>,
) -> CustomInput<'a> {
    CustomInput {
        name,
        length: std::fs::metadata(path).expect("metadata").len(),
        open,
    }
}

type ReadPacket = (i32, i64, i64, i32, Vec<u8>);

/// Each packet's stream, timestamps, flags and bytes, then the first packet after seeks to a
/// quarter and to the middle of the input's duration; with them the error that ended the packets.
fn packets_and_landings(input: &mut DemuxInput) -> (Vec<ReadPacket>, Option<String>) {
    let mut seen = Vec::new();
    let mut record = |packet: &AVPacket| {
        seen.push((
            packet.stream_index,
            packet.pts,
            packet.dts,
            packet.flags,
            // SAFETY: a read packet's `data` holds `size` bytes until the packet drops.
            unsafe {
                std::slice::from_raw_parts(packet.data, usize::try_from(packet.size).unwrap_or(0))
            }
            .to_vec(),
        ));
    };
    let failed = loop {
        match input.read_packet() {
            Ok(Some(packet)) => record(&packet),
            Ok(None) => break None,
            Err(error) => break Some(error.to_string()),
        }
    };
    let duration = input.duration.max(0);
    let backward = i32::try_from(ffi::AVSEEK_FLAG_BACKWARD).expect("flag fits");
    for target in [duration / 4, duration / 2] {
        if input.seek(-1, target, backward).is_ok()
            && let Ok(Some(packet)) = input.read_packet()
        {
            record(&packet);
        }
    }
    (seen, failed)
}

#[test]
fn a_custom_input_reads_the_same_packets_as_the_file() {
    let directory = alpha2_test_support::tests_dir().join("corpus");
    let mut compared = 0;
    let mut refused = Vec::new();
    let mut entries = std::fs::read_dir(&directory)
        .expect("the corpus")
        .map(|entry| entry.expect("an entry").path())
        .filter(|path| path.is_file())
        .collect::<Vec<_>>();
    entries.sort();
    for path in entries {
        let Ok(mut file) = open_input(InputLocation::File(&path), CONTAINERS, None) else {
            continue;
        };
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .expect("a name");
        let opened = || -> io::Result<Box<dyn InputReader>> {
            Ok(Box::new(std::io::BufReader::new(File::open(&path)?)))
        };
        let source = custom(&path, name, &opened);
        let mut read = open_input(InputLocation::Custom(&source), CONTAINERS, None)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        assert_eq!(
            read.iformat().name(),
            file.iformat().name(),
            "{}",
            path.display()
        );
        assert_eq!(read.nb_streams, file.nb_streams, "{}", path.display());
        assert_eq!(read.duration, file.duration, "{}", path.display());
        let (packets, failed) = packets_and_landings(&mut file);
        assert!(
            packets_and_landings(&mut read) == (packets, failed.clone()),
            "{}: the packets, seek landings or errors differ",
            path.display()
        );
        if failed.is_some() {
            refused.push(name.to_owned());
        }
        compared += 1;
    }
    assert!(compared > 50, "only {compared} corpus files opened");
    assert_eq!(refused, ["audio-chained.oga"]);
}

#[test]
fn a_custom_input_refuses_every_nested_open() {
    let path = corpus("h264-bt709-copy.mp4");
    let opened = || -> io::Result<Box<dyn InputReader>> { Ok(Box::new(File::open(&path)?)) };
    let source = custom(&path, "h264-bt709-copy.mp4", &opened);
    let mut input =
        open_input(InputLocation::Custom(&source), CONTAINERS, None).expect("the input opens");
    let context = input.as_ptr().cast_mut();
    for url in [
        c"file:/etc/hosts",
        c"h264-bt709-copy.mp4",
        c"https://example.invalid/a",
    ] {
        let mut io: *mut ffi::AVIOContext = ptr::null_mut();
        // SAFETY: the context is open and exclusively borrowed; `io_open` writes only `io`.
        let opened = unsafe {
            let open = (*context).io_open.expect("an io_open callback");
            open(context, &raw mut io, url.as_ptr(), 1, ptr::null_mut())
        };
        assert_eq!(opened, ffi::AVERROR(ffi::EPERM), "{url:?}");
        assert!(io.is_null());
    }
    assert!(input.read_packet().expect("a packet").is_some());
}

#[test]
fn a_failed_custom_read_is_kept_and_stops_the_call() {
    struct Failing(File, u64);
    impl Read for Failing {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let at = self.0.stream_position()?;
            if at >= self.1 {
                return Err(io::Error::other("the source went away"));
            }
            let length = buffer
                .len()
                .min(usize::try_from(self.1 - at).unwrap_or(usize::MAX));
            self.0.read(&mut buffer[..length])
        }
    }
    impl Seek for Failing {
        fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
            self.0.seek(position)
        }
    }
    let path = corpus("h264-long-gop.mp4");
    let opened =
        || -> io::Result<Box<dyn InputReader>> { Ok(Box::new(Failing(File::open(&path)?, 4096))) };
    let source = custom(&path, "h264-long-gop.mp4", &opened);
    let failed = open_input(InputLocation::Custom(&source), CONTAINERS, None)
        .err()
        .expect("a reader that fails fails the open");
    assert!(
        matches!(&failed, OpenInputError::Read(error) if error.to_string() == "the source went away"),
        "{failed}"
    );
}

fn default_audio(name: &str, usable: impl Fn(usize) -> bool) -> Option<usize> {
    open_input(InputLocation::File(&corpus(name)), c"mov", None)
        .expect(name)
        .default_stream(ffi::AVMEDIA_TYPE_AUDIO, usable)
}

#[test]
fn the_default_stream_is_the_first_flagged_one_else_the_first() {
    assert_eq!(default_audio("audio-two-streams.mov", |_| true), Some(0));
    assert_eq!(default_audio("audio-default-second.mov", |_| true), Some(1));
    assert_eq!(default_audio("audio-two-defaults.mov", |_| true), Some(0));
}

#[test]
fn the_default_stream_is_one_the_caller_can_use() {
    let name = "audio-disallowed-first.mov";
    assert_eq!(default_audio(name, |index| index != 0), Some(1));
    assert_eq!(default_audio(name, |_| false), None);
    let second = "audio-default-second.mov";
    assert_eq!(default_audio(second, |index| index != 1), Some(0));
}

#[test]
fn reading_an_open_inputs_bytes_leaves_its_demuxer_where_it_was() {
    for name in [
        "h264-pcm-index-first.mov",
        "h264-pcm-index-first.mkv",
        "h264-bt709-copy.ts",
        "odd-dimensions.avi",
    ] {
        let path = corpus(name);
        let whole = std::fs::read(&path).expect("the file");
        let opened =
            || -> io::Result<Box<dyn InputReader>> { Ok(Box::new(io::Cursor::new(whole.clone()))) };
        let source = custom(&path, name, &opened);
        for location in [InputLocation::File(&path), InputLocation::Custom(&source)] {
            let open = || open_input(location, CONTAINERS, None).expect("opens");
            let (mut plain, mut watched) = (open(), open());
            let mut packets = 0;
            while let Some(expected) = plain.read_packet().expect("a packet or the end") {
                let packet = watched
                    .read_packet()
                    .expect("a packet")
                    .expect("as many packets");
                assert_eq!(
                    (packet.stream_index, packet.pos, packet.size),
                    (expected.stream_index, expected.pos, expected.size),
                    "{name}"
                );
                if packets % 25 == 0 {
                    let mut bytes = watched.bytes().expect("its bytes");
                    assert_eq!(bytes.length().expect("length"), whole.len() as u64);
                    bytes.rewind().expect("rewind");
                    let mut read = Vec::new();
                    bytes.read_to_end(&mut read).expect("read");
                    assert!(read == whole, "{name}");
                }
                packets += 1;
            }
            assert!(watched.read_packet().expect("the end").is_none(), "{name}");
        }
    }
}

#[test]
fn packet_times_are_taken_only_for_the_index_they_describe() {
    let file = corpus("h264-bt709-copy.mp4");
    let open = || open_input(InputLocation::File(&file), c"mov", None).expect("open");
    let moved = {
        let input = open();
        (0..input.index_len(0))
            .map(|at| {
                let entry = input.index_entry(0, at).expect("an entry");
                PacketTime {
                    position: entry.position,
                    demuxed_dts: entry.timestamp,
                    demuxed_pts: entry.timestamp,
                    keyframe: entry.keyframe,
                    dts: entry.timestamp + 7,
                    pts: entry.timestamp + 9,
                    duration: 11,
                    role: match at {
                        1 => PacketRole::Hidden,
                        2 => PacketRole::Dropped,
                        _ => PacketRole::Shown,
                    },
                }
            })
            .collect::<Vec<_>>()
    };
    let read = |input: &mut DemuxInput| {
        input.discard_all_but(0);
        let mut packets = Vec::new();
        while let Some(packet) = input.read_packet().expect("read") {
            if packet.stream_index != 0 {
                continue;
            }
            let discarded = packet.flags & ffi::AV_PKT_FLAG_DISCARD.cast_signed() != 0;
            packets.push((packet.pts, packet.dts, packet.duration, discarded));
        }
        packets
    };
    let stored = read(&mut open());

    let mut short = moved.clone();
    short.pop();
    let mut elsewhere = moved.clone();
    elsewhere[5].position += 1;
    for wrong in [short, elsewhere] {
        let mut input = open();
        assert!(!input.retime(0, wrong));
        assert_eq!(read(&mut input), stored);
    }

    let mut input = open();
    assert!(input.retime(0, moved.clone()));
    let handed_out = moved
        .iter()
        .filter(|packet| packet.role != PacketRole::Dropped)
        .map(|packet| {
            let hidden = packet.role == PacketRole::Hidden;
            (packet.pts, packet.dts, packet.duration, hidden)
        })
        .collect::<Vec<_>>();
    assert_eq!(read(&mut input), handed_out);
}
