//! How long after a device takes a sample the sample is heard.

use std::time::{Duration, Instant};

const READ_EVERY: Duration = Duration::from_millis(250);
const LONGEST: Duration = Duration::from_secs(1);
const NEW_ROUTE: Duration = Duration::from_millis(20);

#[derive(Default)]
pub(super) struct SmoothedDelay {
    held: Option<Duration>,
    read_at: Option<Instant>,
}

impl SmoothedDelay {
    pub(super) fn at(
        &mut self,
        now: Instant,
        read: impl FnOnce() -> Option<Duration>,
    ) -> Option<Duration> {
        let recent = self
            .read_at
            .is_some_and(|at| now.saturating_duration_since(at) < READ_EVERY);
        if self.held.is_some() && recent {
            return self.held;
        }
        self.read_at = Some(now);
        if let Some(delay) = read().filter(|delay| *delay <= LONGEST) {
            self.held = Some(match self.held {
                Some(held) if held.abs_diff(delay) <= NEW_ROUTE => (held * 7 + delay) / 8,
                _ => delay,
            });
        }
        self.held
    }
}

#[cfg(any(test, target_os = "android"))]
pub(super) struct Presented {
    pub(super) frame: i64,
    pub(super) at: Duration,
}

#[cfg(any(test, target_os = "android"))]
pub(super) fn behind_written(
    written: i64,
    presented: &Presented,
    now: Duration,
    sample_rate: u32,
) -> Option<Duration> {
    let rate = f64::from(sample_rate);
    let since = now.checked_sub(presented.at)?.as_secs_f64();
    let waiting = u32::try_from(written.checked_sub(presented.frame)?).ok()?;
    Duration::try_from_secs_f64(f64::from(waiting) / rate - since).ok()
}

#[cfg(target_os = "android")]
pub(super) fn of_stream(
    stream: &cpal::Stream,
    playing_since: Duration,
    sample_rate: u32,
) -> Option<Duration> {
    use cpal::platform::{AAudioHost, StreamInner};
    use cpal::traits::{DeviceTrait, HostTrait};
    use ndk::audio::Clockid;

    type AAudioStream = <<AAudioHost as HostTrait>::Device as DeviceTrait>::Stream;

    let StreamInner::AAudio(AAudioStream::Output(stream)) = stream.as_inner() else {
        return None;
    };
    let stream = stream.lock().ok()?;
    let stamp = stream.timestamp(Clockid::Monotonic).ok()?;
    let presented = Presented {
        frame: stamp.frame_position,
        at: Duration::from_nanos(u64::try_from(stamp.time_nanoseconds).ok()?),
    };
    (presented.at >= playing_since)
        .then(|| {
            behind_written(
                stream.frames_written(),
                &presented,
                alpha2_os::monotonic_time(),
                sample_rate,
            )
        })
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn a_delay_is_averaged_until_it_jumps() {
        let start = Instant::now();
        let mut delay = SmoothedDelay::default();
        assert_eq!(delay.at(start, || None), None);
        assert_eq!(delay.at(start + ms(1), || Some(ms(1_001))), None);
        for (at, read, held) in [
            (2, Some(ms(100)), ms(100)),
            (100, Some(ms(900)), ms(100)),
            (252, Some(ms(108)), ms(101)),
            (502, None, ms(101)),
            (752, Some(ms(1_001)), ms(101)),
            (1_002, Some(ms(93)), ms(100)),
            (1_252, Some(ms(250)), ms(250)),
            (1_502, Some(ms(40)), ms(40)),
        ] {
            assert_eq!(delay.at(start + ms(at), || read), Some(held), "at {at} ms");
        }
    }

    #[test]
    fn a_known_delay_is_read_again_only_after_a_while() {
        let start = Instant::now();
        let mut delay = SmoothedDelay::default();
        let mut reads = 0;
        for at in 0..1_000 {
            delay.at(start + ms(at), || {
                reads += 1;
                (at >= 10).then_some(ms(50))
            });
        }
        assert_eq!(reads, 14);
    }

    #[test]
    fn what_is_written_and_not_presented_yet_is_the_delay() {
        let presented = |frame, at| Presented { frame, at: ms(at) };
        for (written, presented, now, expected) in [
            (4_800, presented(0, 0), 0, Some(ms(100))),
            (4_800, presented(0, 0), 40, Some(ms(60))),
            (96_000, presented(91_200, 5_000), 5_010, Some(ms(90))),
            (4_800, presented(0, 0), 101, None),
            (0, presented(1, 0), 0, None),
            (4_800, presented(0, 10), 9, None),
        ] {
            assert_eq!(
                behind_written(written, &presented, ms(now), 48_000),
                expected,
                "{written} written, frame {} at {:?}, now {now} ms",
                presented.frame,
                presented.at
            );
        }
    }
}
