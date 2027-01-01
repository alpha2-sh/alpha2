use alpha2_time::{AudioTimes, MediaTime, TICKS_PER_SECOND};

use crate::{Drift, PlacedSound, Stretches, TimedSound, shifted};

const RATE: i64 = 48_000;
const PACKET: i64 = 1_024;

fn wave(at: i64) -> f32 {
    #[expect(clippy::cast_precision_loss, reason = "a phase in f64")]
    let phase = at as f64 * 997.0 / 48_000.0;
    #[expect(clippy::cast_possible_truncation, reason = "a sample")]
    let sample = libm::sin(phase * std::f64::consts::TAU) as f32;
    sample
}

fn packets(seconds: i64, stated: impl Fn(i64, i64) -> i64) -> Vec<TimedSound> {
    (0..seconds * RATE / PACKET)
        .map(|index| {
            let from = index * PACKET;
            TimedSound {
                time: stated(index, from),
                cut: 0,
                rate: 48_000,
                planes: vec![(from..from + PACKET).map(wave).collect()],
                after_damage: false,
            }
        })
        .collect()
}

fn jittering(index: i64, from: i64) -> i64 {
    from + (index * 7_919 % 385) - 192
}

fn slow(_: i64, from: i64) -> i64 {
    from * 1_004 / 1_000
}

fn decoded(packets: &[TimedSound]) -> Vec<PlacedSound> {
    let mut stretches = Stretches::new((1, RATE));
    let mut placed = packets
        .iter()
        .filter_map(|packet| stretches.push(packet.clone()))
        .collect::<Vec<_>>();
    placed.extend(stretches.finish());
    placed
}

fn timeline(placed: &[PlacedSound]) -> (i64, Vec<f32>) {
    let mut sound = Vec::new();
    for piece in placed {
        assert_eq!(
            piece.at,
            placed[0].at + i64::try_from(sound.len()).expect("small"),
            "the pieces touch"
        );
        sound.extend_from_slice(&piece.planes[0]);
    }
    (placed[0].at, sound)
}

#[test]
fn a_decode_that_starts_a_stretch_early_places_the_samples_of_a_whole_one() {
    for stated in [jittering, slow] {
        let whole = packets(16, stated);
        let (start, sound) = timeline(&decoded(&whole));
        for target in [0, 1_999, 96_000, 100_000, 300_001, 480_000, 671_999] {
            let time = MediaTime::from_ticks(target * TICKS_PER_SECOND / RATE);
            let reach = AudioTimes::Uneven.seek_reach(time).ticks() * RATE / TICKS_PER_SECOND;
            let from = whole.partition_point(|packet| packet.time <= target - reach - PACKET);
            let (at, part) = timeline(&decoded(&whole[from.saturating_sub(1)..]));
            let skip = |start: i64| usize::try_from(target.max(start) - start).expect("covered");
            assert_eq!(part[skip(at)..], sound[skip(start)..], "from {target}");
        }
    }
}

#[test]
fn stretches_lie_where_their_times_say_in_the_mean() {
    let (start, sound) = timeline(&decoded(&packets(20, slow)));
    assert!(start.abs() <= 192, "{start}");
    let end = start + i64::try_from(sound.len()).expect("small");
    let stated = (20 * RATE / PACKET * PACKET) * 1_004 / 1_000;
    assert!((end - stated).abs() <= 400, "{end} for {stated}");
}

#[test]
fn a_stretch_meets_the_next_without_a_step() {
    let steepest = libm::sinf(997.0 / 48_000.0 * std::f32::consts::TAU);
    for stated in [jittering, slow] {
        let (_, sound) = timeline(&decoded(&packets(16, stated)));
        let step = sound
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max);
        assert!(step <= steepest * 1.1, "{step} for {steepest}");
    }
}

#[test]
fn a_gap_keeps_its_length() {
    let second = 2 * RATE;
    let sound = packets(8, |index, from| {
        jittering(index, from) + if from >= 3 * RATE { second } else { 0 }
    });
    let placed = decoded(&sound);
    let silent = placed
        .windows(2)
        .map(|pair| {
            pair[1].at - pair[0].at - i64::try_from(pair[0].planes[0].len()).expect("small")
        })
        .filter(|gap| *gap != 0)
        .collect::<Vec<_>>();
    assert_eq!(silent.len(), 1, "{silent:?}");
    assert!((silent[0] - second).abs() < 200, "{silent:?}");
}

#[test]
fn a_short_last_stretch_and_lost_sound_keep_their_places() {
    let mut sound = packets(5, jittering);
    sound[100].after_damage = true;
    let last = sound.len() - 1;
    sound[last].time += 1_500;
    for plane in &mut sound[last].planes {
        plane.truncate(64);
    }
    let placed = decoded(&sound);
    assert_eq!(placed.iter().filter(|piece| piece.after_damage).count(), 1);
    let last = placed.last().expect("sound");
    assert_eq!(
        (last.at, last.planes[0].len()),
        (sound[sound.len() - 1].time, 64)
    );
}

fn followed(stated: impl Fn(i64, i64) -> i64) -> Vec<(i64, usize)> {
    let mut drift = Drift::new((1, RATE));
    let mut end = 0;
    packets(60, stated)
        .into_iter()
        .map(|mut packet| {
            let ahead = packet.time - end;
            let by = drift.due(packet.time, ahead, packet.planes[0].len(), packet.rate);
            if by != 0 {
                packet.planes = shifted(&packet.planes, by, packet.rate).expect("long enough");
            }
            let placed = (packet.time, packet.planes[0].len());
            end += i64::try_from(placed.1).expect("small");
            placed
        })
        .collect()
}

#[test]
fn sound_that_drifts_from_its_count_is_moved_every_two_seconds() {
    let mut end = 0;
    for (time, frames) in followed(|_, from| from + from / 10_000) {
        assert!((time - end).abs() <= 20, "{time} is placed at {end}");
        end += i64::try_from(frames).expect("small");
    }
}

#[test]
fn even_times_and_their_rounding_move_nothing() {
    for stated in [
        |_, from| from,
        |_, from: i64| from / 3 * 3,
        |index, from| from + index % 3 - 1,
    ] {
        assert!(followed(stated).iter().all(|(_, frames)| *frames == 1_024));
    }
}
