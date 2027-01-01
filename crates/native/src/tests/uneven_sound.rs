use alpha2_container::{
    ContainerWriter, MatroskaFlavor, MatroskaWriter, Mp4Flavor, Mp4Writer, Packet,
};

use super::ogg_and_flac::{RATE, sound_from, wrong_cuts};
use super::seeking::matroska_pcm_of_packets;
use super::*;

const SECONDS: i64 = 16;

fn jittering(at: i64) -> i64 {
    at + (at / 960 * 7_919) % 385 - 192
}

fn slow(at: i64) -> i64 {
    at * 1_004 / 1_000
}

fn writer(path: &Path) -> Box<dyn ContainerWriter> {
    let file = fs::File::create_new(path).expect("file");
    match path.extension().and_then(std::ffi::OsStr::to_str) {
        Some("webm") => Box::new(MatroskaWriter::create(file, MatroskaFlavor::WebM)),
        Some("mkv") => Box::new(MatroskaWriter::create(file, MatroskaFlavor::Matroska)),
        _ => Box::new(Mp4Writer::create(file, Mp4Flavor::Mp4)),
    }
}

fn repeated(file: &str, path: &Path, frames: i64, stated: fn(i64) -> i64) {
    let mut reader = alpha2_container::open(&corpus(file)).expect("open");
    let mut track = reader.tracks()[0].clone();
    track.timescale = RATE;
    let mut packets = Vec::new();
    while let Some(packet) = reader.next_packet(track.id).expect("packet") {
        packets.push(packet.data);
    }
    let mut writer = writer(path);
    let id = writer.add_track(&track).expect("track");
    let count = SECONDS * i64::from(RATE) / frames;
    for (index, data) in (0..count).zip(packets.iter().cycle()) {
        let at = stated(index * frames).max(0);
        writer
            .write(Packet {
                track: id,
                pts: at,
                dts: at,
                duration: stated((index + 1) * frames) - at,
                keyframe: true,
                data: data.clone(),
                discard: (0, 0),
                hidden: false,
                description: 0,
            })
            .expect("write");
    }
    writer.finish().expect("finish");
}

const CUTS: [i64; 9] = [
    4_000, 48_000, 95_998, 96_002, 144_000, 200_002, 432_000, 500_002, 672_000,
];

#[test]
fn a_cut_in_sound_with_uneven_times_plays_the_samples_of_the_whole_file() {
    let directory = scratch_dir("uneven-sound");
    let mut wrong = Vec::new();
    for (file, frames, extensions) in [
        ("audio-seek-aac.mkv", 1_024, &["mp4", "mkv"][..]),
        ("audio-seek-libopus.webm", 960, &["mp4", "webm"][..]),
    ] {
        for (name, stated) in [("jittering", jittering as fn(i64) -> i64), ("slow", slow)] {
            for extension in extensions {
                let path = directory.join(format!("{name}-{frames}.{extension}"));
                repeated(file, &path, frames, stated);
                wrong.extend(
                    wrong_cuts(&path, &CUTS, 2e-3)
                        .into_iter()
                        .map(|cut| (format!("{name}-{frames}.{extension}"), cut)),
                );
            }
        }
    }
    for (name, stated) in [("jittering", jittering as fn(i64) -> i64), ("slow", slow)] {
        let (path, _) = matroska_pcm_of_packets(&[960], SECONDS, stated);
        wrong.extend(
            wrong_cuts(&path, &CUTS, 1e-6)
                .into_iter()
                .map(|cut| (format!("{name} PCM"), cut)),
        );
        fs::remove_file(&path).expect("remove");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn sound_that_runs_slower_than_its_times_keeps_to_them_without_holes() {
    let (path, _) = matroska_pcm_of_packets(&[960], SECONDS, slow);
    let mut decoder = NativeAudioDecoder::open(&path, RATE).expect("open");
    let sound = sound_from(&mut decoder, None, usize::MAX);
    drop(decoder);
    fs::remove_file(&path).expect("remove");
    let end = sound.start + i64::try_from(sound.planes[0].len()).expect("small");
    let stated = slow(SECONDS * i64::from(RATE));
    assert!((end - stated).abs() <= 400, "{end} for {stated}");
    let silent = sound.planes[0]
        .chunk_by(|one, next| (*one == 0.0) == (*next == 0.0))
        .filter(|run| run[0] == 0.0 && run.len() > 4)
        .map(<[f32]>::len)
        .collect::<Vec<_>>();
    assert!(silent.is_empty(), "{silent:?}");
}
