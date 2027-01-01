//! Speaker layouts mixed into each other with the default matrix of `swresample`, which leaves out
//! the low-frequency channel.

use std::f32::consts::FRAC_1_SQRT_2;

use alpha2_media::{Speaker, SpeakerLayout};

pub(crate) fn mix_part(
    planes: &[Vec<f32>],
    from: SpeakerLayout,
    to: SpeakerLayout,
) -> Vec<Vec<f32>> {
    let [mono] = planes else {
        return rematrix(planes, from, to);
    };
    let to = to.speakers();
    let gives = |speaker: Speaker| to.contains(&speaker);
    let targets: &[Speaker] = if gives(Speaker::FrontLeft) && gives(Speaker::FrontRight) {
        &[Speaker::FrontLeft, Speaker::FrontRight]
    } else if gives(Speaker::FrontCenter) {
        &[Speaker::FrontCenter]
    } else {
        &to[..1]
    };
    to.iter()
        .map(|speaker| {
            if targets.contains(speaker) {
                mono.clone()
            } else {
                vec![0.0; mono.len()]
            }
        })
        .collect()
}

fn rematrix(planes: &[Vec<f32>], from: SpeakerLayout, to: SpeakerLayout) -> Vec<Vec<f32>> {
    let frames = planes.first().map_or(0, Vec::len);
    let mut mixed = vec![vec![0.0_f32; frames]; to.speakers().len()];
    for (speaker, plane) in from.speakers().iter().zip(planes) {
        for (target, weight) in targets(*speaker, from.speakers(), to.speakers()) {
            let Some(at) = to.speakers().iter().position(|named| *named == target) else {
                continue;
            };
            for (sum, sample) in mixed[at].iter_mut().zip(plane) {
                *sum += sample * weight;
            }
        }
    }
    mixed
}

fn targets(speaker: Speaker, from: &[Speaker], to: &[Speaker]) -> Vec<(Speaker, f32)> {
    use Speaker::{
        BackCenter, BackLeft, BackRight, FrontCenter, FrontLeft, FrontLeftOfCenter, FrontRight,
        FrontRightOfCenter, SideLeft, SideRight,
    };
    let given = |other: Speaker| to.contains(&other);
    let beside = |other: Speaker| {
        if from.contains(&other) {
            FRAC_1_SQRT_2
        } else {
            1.0
        }
    };
    let surround = |other: Speaker, front: Speaker| {
        if given(other) {
            vec![(other, beside(other))]
        } else if given(BackCenter) {
            vec![(BackCenter, FRAC_1_SQRT_2)]
        } else if given(front) {
            vec![(front, FRAC_1_SQRT_2)]
        } else {
            vec![(FrontCenter, 0.5)]
        }
    };
    let center = |weight: f32, front: f32| {
        [
            (BackLeft, BackRight, weight),
            (SideLeft, SideRight, weight),
            (FrontLeft, FrontRight, front),
        ]
        .into_iter()
        .find(|(left, _, _)| given(*left))
        .map_or_else(
            || vec![(FrontCenter, front)],
            |(left, right, weight)| vec![(left, weight), (right, weight)],
        )
    };
    match speaker {
        shared if given(shared) => vec![(shared, 1.0)],
        FrontCenter => vec![(FrontLeft, FRAC_1_SQRT_2), (FrontRight, FRAC_1_SQRT_2)],
        BackCenter => center(FRAC_1_SQRT_2, 0.5),
        BackLeft => surround(SideLeft, FrontLeft),
        BackRight => surround(SideRight, FrontRight),
        SideLeft => surround(BackLeft, FrontLeft),
        SideRight => surround(BackRight, FrontRight),
        FrontLeftOfCenter if given(FrontLeft) => vec![(FrontLeft, 1.0)],
        FrontRightOfCenter if given(FrontRight) => vec![(FrontRight, 1.0)],
        FrontLeft | FrontRight | FrontLeftOfCenter | FrontRightOfCenter => {
            vec![(FrontCenter, FRAC_1_SQRT_2)]
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use alpha2_media::Speaker::{
        BackCenter, BackLeft, BackRight, FrontCenter, FrontLeft, FrontRight, LowFrequency,
        SideLeft, SideRight,
    };

    use super::*;

    const HALF: f32 = FRAC_1_SQRT_2;

    fn matrix(from: &[Speaker], to: &[Speaker]) -> Vec<Vec<f32>> {
        let layout = |speakers| SpeakerLayout::new(speakers).expect("layout");
        (0..from.len())
            .map(|channel| {
                let planes = (0..from.len())
                    .map(|plane| vec![if plane == channel { 1.0 } else { 0.0 }])
                    .collect::<Vec<_>>();
                rematrix(&planes, layout(from), layout(to))
                    .into_iter()
                    .map(|plane| plane[0])
                    .collect()
            })
            .collect()
    }

    #[test]
    fn a_part_of_one_channel_plays_on_both_sides_else_in_the_center() {
        let part = |from: Speaker, to: &[Speaker]| {
            let layout = |speakers| SpeakerLayout::new(speakers).expect("layout");
            mix_part(&[vec![0.5]], layout(&[from]), layout(to)).concat()
        };
        for from in [FrontCenter, FrontLeft, LowFrequency] {
            assert_eq!(part(from, &[FrontLeft, FrontRight]), [0.5, 0.5]);
            assert_eq!(
                part(from, &[FrontLeft, FrontRight, FrontCenter, LowFrequency]),
                [0.5, 0.5, 0.0, 0.0]
            );
            assert_eq!(part(from, &[FrontCenter, BackCenter]), [0.5, 0.0]);
            assert_eq!(part(from, &[FrontLeft]), [0.5]);
        }
    }

    #[test]
    fn layouts_mix_as_ffmpeg_mixes_them() {
        let stereo = [FrontLeft, FrontRight];
        let back = [
            FrontLeft,
            FrontRight,
            FrontCenter,
            LowFrequency,
            BackLeft,
            BackRight,
        ];
        let around = [
            FrontLeft,
            FrontRight,
            FrontCenter,
            LowFrequency,
            BackCenter,
            SideLeft,
            SideRight,
        ];
        assert_eq!(matrix(&[FrontCenter], &stereo), [[HALF, HALF]]);
        assert_eq!(matrix(&stereo, &[FrontCenter]), [[HALF], [HALF]]);
        assert_eq!(
            matrix(&stereo, &back),
            [
                [1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0, 0.0, 0.0]
            ]
        );
        assert_eq!(
            matrix(&back, &stereo),
            [
                [1.0, 0.0],
                [0.0, 1.0],
                [HALF, HALF],
                [0.0, 0.0],
                [HALF, 0.0],
                [0.0, HALF]
            ]
        );
        assert_eq!(
            matrix(&back, &[FrontCenter]),
            [[HALF], [HALF], [1.0], [0.0], [0.5], [0.5]]
        );
        assert_eq!(
            matrix(&around, &stereo),
            [
                [1.0, 0.0],
                [0.0, 1.0],
                [HALF, HALF],
                [0.0, 0.0],
                [0.5, 0.5],
                [HALF, 0.0],
                [0.0, HALF]
            ]
        );
        assert_eq!(
            matrix(&around, &back)[4..],
            [
                [0.0, 0.0, 0.0, 0.0, HALF, HALF],
                [0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 0.0, 0.0, 1.0]
            ]
        );
        let both = [BackLeft, BackRight, SideLeft, SideRight];
        assert_eq!(
            matrix(&both, &back)[2..],
            [
                [0.0, 0.0, 0.0, 0.0, HALF, 0.0],
                [0.0, 0.0, 0.0, 0.0, 0.0, HALF]
            ]
        );
    }
}
