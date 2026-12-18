use super::*;

#[test]
fn a_picture_size_is_whole_and_in_range() {
    for (width, height) in [
        (320.5, 180.0),
        (4_294_967_616.0, 180.0),
        (f64::NAN, 180.0),
        (-1.0, 180.0),
        (0.0, 180.0),
        (16_385.0, 180.0),
        (320.0, f64::INFINITY),
    ] {
        let error = canvas_size(width, height).expect_err("refused");
        assert_eq!(
            error,
            format!("a picture is 1 to 16384 pixels on each side, not {width}x{height}")
        );
    }
    assert_eq!(canvas_size(1.0, 16_384.0), Ok((1, 16_384)));
    assert_eq!(canvas_size(320.0, 180.0), Ok((320, 180)));
}

#[test]
fn counts_and_frame_rate_terms_are_whole_u32_numbers() {
    for value in [320.5, 4_294_967_616.0, f64::NAN, -1.0, f64::INFINITY] {
        assert!(
            count(value)
                .expect_err("refused")
                .ends_with(&format!("not {value}"))
        );
        assert!(
            frame_rate_term(value)
                .expect_err("refused")
                .ends_with(&format!("not {value}"))
        );
    }
    for (value, whole) in [(0.0, 0), (1.0, 1), (30.0, 30), (4_294_967_295.0, u32::MAX)] {
        assert_eq!(count(value), Ok(whole));
        assert_eq!(frame_rate_term(value), Ok(whole));
    }
}
