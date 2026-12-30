use super::*;

const UHD_TEN_BIT: u64 = 3840 * 2160 * 3;

const SOFTWARE: DecoderDemand = DecoderDemand {
    frame_bytes: UHD_TEN_BIT,
    software_reads: 7,
    hardware_reads: 0,
    hardware_threads: 2,
    falls_back: false,
    shares_memory: false,
};

const HARDWARE: DecoderDemand = DecoderDemand {
    software_reads: 0,
    hardware_reads: 7,
    falls_back: true,
    ..SOFTWARE
};

const MOST: DecoderShape = DecoderShape {
    sessions: 8,
    threads: 6,
};

fn pictures(count: u64) -> u64 {
    count * UHD_TEN_BIT
}

fn shape(sessions: usize, threads: i64) -> DecoderShape {
    DecoderShape { sessions, threads }
}

#[test]
fn a_software_session_takes_its_threads_pictures_and_a_discrete_gpus_takes_three() {
    assert_eq!(SOFTWARE.session_bytes(shape(7, 6)), pictures(7 * 16));
    assert_eq!(HARDWARE.session_bytes(shape(7, 6)), pictures(7 * 3 + 16));
    let shared = DecoderDemand {
        shares_memory: true,
        ..HARDWARE
    };
    assert_eq!(shared.session_bytes(shape(7, 6)), pictures(7 * 8 + 16));
    assert_eq!(
        [SOFTWARE, HARDWARE, shared].map(|demand| demand.queue_bytes()),
        [pictures(7), 0, pictures(7)]
    );
}

#[test]
fn decoders_lose_idle_sessions_then_threads_then_sessions() {
    let fitted = |room| SOFTWARE.fitted(MOST, false, pictures(room));
    assert_eq!(fitted(8 * 16), MOST);
    assert_eq!(fitted(8 * 16 - 1), shape(7, 6));
    assert_eq!(fitted(7 * 16 - 1), shape(7, 5));
    assert_eq!(fitted(7 * 6), shape(7, 1));
    assert_eq!(fitted(7 * 6 - 1), shape(6, 1));
    assert_eq!(fitted(1), shape(1, 1));
}

#[test]
fn a_given_session_count_stays() {
    let given = |sessions, room| SOFTWARE.fitted(shape(sessions, 6), true, pictures(room));
    assert_eq!(given(2, 32), shape(2, 6));
    assert_eq!(given(2, 20), shape(2, 3));
    assert_eq!(given(2, 1), shape(2, 1));
}

#[test]
fn seven_gpu_sessions_and_a_fallback_fit_under_a_gibibyte() {
    let fitted = HARDWARE.fitted(MOST, false, (1 << 30) * 4 / 5);
    assert_eq!(fitted.sessions, 7);
    assert!(HARDWARE.session_bytes(fitted) <= (1 << 30) * 4 / 5);
}
