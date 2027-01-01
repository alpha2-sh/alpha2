use alpha2_media::{BitDepth, Chroma, Container};
use alpha2_test_support::{Capability, available};

use super::pixel_outputs::{config, fill, layout};
use super::*;

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;
const PICTURES: u32 = 90;
const PAIRS: usize = 5;
const ENCODER: &str = "hevc_videotoolbox";

type Units = Vec<Vec<u8>>;

fn moving(picture: u32, plane: usize, x: usize, y: usize) -> u8 {
    let picture = picture as usize;
    let texture = (x * 7 + y * 13 + picture * 3) ^ (x * y / 32 + plane * 50);
    u8::try_from(32 + texture % 192).expect("a byte")
}

fn written(name: &str, settings: &VideoEncodeConfig) -> Result<PathBuf, EncodeError> {
    let path = output_path(name);
    let _ = fs::remove_file(&path);
    let mut sink = NativeVideoEncodeSink::create_with_encoder(&path, settings, ENCODER)?;
    let pixels = sink.selection().pixels;
    let mut frame = crate::packed_frame(WIDTH, HEIGHT, pixels).expect("a frame");
    for picture in 0..PICTURES {
        fill(&mut frame, pixels, WIDTH, HEIGHT, |plane, x, y| {
            let code = u16::from(moving(picture, plane, x, y));
            if pixels.bit_depth == BitDepth::Eight {
                code
            } else {
                code << 2
            }
        });
        sink.write_prepared_video(
            &mut frame,
            MediaTime::from_ticks(i64::from(picture) * 4_000),
        )?;
    }
    sink.finish(&CancelToken::default())?;
    Ok(path)
}

fn length_prefixed(mut packet: &[u8]) -> Units {
    let mut units = Vec::new();
    while let Some((length, rest)) = packet.split_first_chunk::<4>() {
        let (unit, rest) = rest.split_at(u32::from_be_bytes(*length) as usize);
        units.push(unit.to_vec());
        packet = rest;
    }
    units
}

fn file_packets(path: &Path) -> Vec<Units> {
    let mut reader = alpha2_container::open(path).expect("opens");
    let id = reader.tracks()[0].id;
    std::iter::from_fn(|| reader.next_packet(id).expect("a packet"))
        .map(|packet| length_prefixed(&packet.data))
        .collect()
}

fn start_coded(packet: &[u8]) -> Units {
    let starts = packet
        .windows(4)
        .enumerate()
        .filter(|(_, bytes)| *bytes == [0, 0, 0, 1])
        .map(|(at, _)| at)
        .chain([packet.len()])
        .collect::<Vec<_>>();
    starts
        .windows(2)
        .map(|unit| packet[unit[0] + 4..unit[1]].to_vec())
        .collect()
}

fn packets_of_the_bare_encoder_with_alpha() -> Result<Vec<Units>, String> {
    let codec = AVCodec::find_encoder_by_name(c"hevc_videotoolbox").ok_or("not registered")?;
    let mut encoder = AVCodecContext::new(&codec);
    let (width, height) = (WIDTH.cast_signed(), HEIGHT.cast_signed());
    encoder.set_width(width);
    encoder.set_height(height);
    encoder.set_pix_fmt(ffi::AV_PIX_FMT_BGRA);
    encoder.set_time_base(ra(1, 30));
    encoder.set_framerate(ra(30, 1));
    encoder.set_bit_rate(8_000_000);
    encoder.set_gop_size(30);
    encoder
        .open(Some(AVDictionary::new(c"alpha_quality", c"0.8", 0).set(
            c"color_range",
            c"pc",
            0,
        )))
        .map_err(|error| error.to_string())?;
    let mut packets = Vec::new();
    for picture in 0..=PICTURES {
        let frame = (picture < PICTURES).then(|| {
            let bytes = (0..HEIGHT as usize)
                .flat_map(|y| {
                    (0..WIDTH as usize * 4).map(move |x| moving(picture, x % 4, x / 4, y))
                })
                .collect::<Vec<_>>();
            let mut frame = alpha2_ffmpeg_bridge::rgba_frame(&bytes, width, height).expect("frame");
            frame.set_format(ffi::AV_PIX_FMT_BGRA);
            frame.set_pts(i64::from(picture));
            alpha2_ffmpeg_bridge::set_frame_color(
                &mut frame,
                (
                    ffi::AVCOL_PRI_BT709,
                    ffi::AVCOL_TRC_BT709,
                    ffi::AVCOL_SPC_RGB,
                    ffi::AVCOL_RANGE_JPEG,
                ),
            );
            frame
        });
        encoder
            .send_frame(frame.as_ref())
            .map_err(|error| error.to_string())?;
        while let Ok(mut packet) = encoder.receive_packet() {
            crate::vt_sei::strip_vt_user_data_sei(&mut packet, alpha2_media::VideoCodec::Hevc)
                .map_err(|error| error.to_string())?;
            packets.push(start_coded(alpha2_ffmpeg_bridge::packet_bytes(&packet)));
        }
    }
    Ok(packets)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut text, byte| {
        write!(text, "{byte:02x}").expect("text");
        text
    })
}

fn differing_units(first: &[Units], second: &[Units]) -> Vec<String> {
    let mut told = Vec::new();
    if first.len() != second.len() {
        told.push(format!("{} and {} packets", first.len(), second.len()));
    }
    for (packet, (first, second)) in first.iter().zip(second).enumerate() {
        if first.len() != second.len() {
            told.push(format!(
                "packet {packet}: {} and {} units",
                first.len(),
                second.len()
            ));
        }
        for (index, (first, second)) in first.iter().zip(second).enumerate() {
            if first != second {
                told.push(format!(
                    "packet {packet} unit {index}: type {}, {} and {} bytes, {} and {}",
                    (first[0] >> 1) & 0x3f,
                    first.len(),
                    second.len(),
                    hex(&first[..first.len().min(24)]),
                    hex(&second[..second.len().min(24)])
                ));
            }
        }
    }
    told
}

#[test]
fn two_hevc_encodes_of_the_same_pictures_are_the_same_bytes() {
    let eight = layout(Chroma::Yuv420, BitDepth::Eight, false);
    let ten = layout(Chroma::Yuv420, BitDepth::Ten, false);
    let mut wrong = Vec::new();
    for (name, pixels) in [("8 bits", eight), ("10 bits", ten)] {
        let settings = config(
            NativeVideoCodec::Hevc,
            Container::Mp4,
            pixels,
            WIDTH,
            HEIGHT,
        );
        for pair in 0..PAIRS {
            let Some(first) =
                available!(Capability::VideotoolboxEncode, written("first", &settings))
            else {
                return;
            };
            let second = written("second", &settings).expect("a second encode");
            let same = fs::read(&first).expect("first") == fs::read(&second).expect("second");
            let units = differing_units(&file_packets(&first), &file_packets(&second));
            if !units.is_empty() || !same {
                wrong.push((name, pair, same, units));
            }
        }
    }
    for pair in 0..PAIRS {
        let first = packets_of_the_bare_encoder_with_alpha().expect("an encode with alpha");
        let second = packets_of_the_bare_encoder_with_alpha().expect("a second encode with alpha");
        let alpha_information = |unit: &Vec<u8>| unit.starts_with(&[39 << 1, 1, 165]);
        assert!(first[0].iter().any(alpha_information), "{:02x?}", first[0]);
        let units = differing_units(&first, &second);
        if !units.is_empty() {
            wrong.push(("with alpha", pair, false, units));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
