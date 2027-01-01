use super::super::*;
use super::{fixture, identity_states, request};

const FULL_HD: [u16; 2] = [1920, 1080];
const FOUR_K: [u16; 2] = [3840, 2160];
const EIGHT_K: [u16; 2] = [7680, 4320];

fn outlined(text: &str, size: f32, [width, height]: [u16; 2], version: u64) -> TextRasterRequest {
    let font_size = size * f32::from(height);
    TextRasterRequest {
        content_version: version,
        max_width: f32::from(width) * 0.95,
        strokes: vec![
            TextStroke {
                color: [0, 0, 0, 255],
                width: 0.05 * font_size,
            };
            3
        ],
        picture_pixels: u64::from(width) * u64::from(height),
        ..request(text, font_size)
    }
}

fn turned(rasterizer: &TextRasterizer, text: &TextRasterRequest, scale: f32) -> Vec<ClusterState> {
    let mut states = identity_states(rasterizer, text);
    for state in &mut states {
        state.scale = [scale; 2];
        state.rotation = 40.0_f32.to_radians();
    }
    states
}

#[test]
fn outlined_letters_that_scale_and_turn_draw_at_four_k_as_at_full_hd() {
    for (version, picture) in [(1, FULL_HD), (2, FOUR_K)] {
        let mut rasterizer = fixture();
        let text = outlined("HELLO\nWORLD", 0.45, picture, version);
        let states = turned(&rasterizer, &text, 2.0);
        let drawn = rasterizer.rasterize_animated(&text, &states);
        assert!(drawn.is_ok(), "{picture:?}: {:?}", drawn.err());
    }
}

#[test]
fn a_still_outlined_sentence_draws_at_eight_k() {
    let text = outlined(
        "THE QUICK BROWN FOX JUMPS OVER THE LAZY DOG AND RUNS AWAY",
        0.2,
        EIGHT_K,
        1,
    );
    let drawn = fixture().rasterize(&text);
    assert!(drawn.is_ok(), "{:?}", drawn.err());
}

#[test]
fn a_smaller_picture_refuses_the_letters_a_larger_one_draws_also_once_they_are_cached() {
    let mut rasterizer = fixture();
    let on = |picture_pixels, content_version| TextRasterRequest {
        content_version,
        picture_pixels,
        ..outlined("HELLO\nWORLD", 0.45, FOUR_K, 1)
    };
    let states = turned(&rasterizer, &on(0, 1), 1.6);
    let cold = rasterizer
        .rasterize_animated(&on(1920 * 1080, 1), &states)
        .map(drop)
        .expect_err("more steps than a small picture allows");
    assert!(
        matches!(
            cold,
            TextRasterError::TooManySteps { needed, allowed: 0x2000_0000 } if needed > 1 << 29
        ),
        "{cold:?}"
    );
    assert!(
        rasterizer
            .rasterize_animated(&on(3840 * 2160, 2), &states)
            .is_ok()
    );
    assert_eq!(
        rasterizer
            .rasterize_animated(&on(1920 * 1080, 3), &states)
            .map(drop),
        Err(cold)
    );
}

fn thirty_letters_over_each_other(strokes: usize) -> TextRasterRequest {
    let text = outlined(&"HELLOWORLD".repeat(3), 0.45, FOUR_K, 1);
    TextRasterRequest {
        max_width: 0.0,
        letter_spacing: -0.5 * text.font_size,
        strokes: text.strokes[..strokes].to_vec(),
        ..text
    }
}

#[test]
fn no_picture_allows_more_than_four_times_the_steps_of_full_hd() {
    let mut rasterizer = fixture();
    let text = TextRasterRequest {
        picture_pixels: alpha2_media::MAX_FRAME_PIXELS,
        ..thirty_letters_over_each_other(3)
    };
    let states = turned(&rasterizer, &text, 2.2);
    let refused = rasterizer
        .rasterize_animated(&text, &states)
        .map(drop)
        .expect_err("too many steps for any picture");
    let TextRasterError::TooManySteps { needed, allowed } = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(allowed, 1 << 31);
    assert_eq!(
        refused.to_string(),
        format!(
            "the text needs at least {needed} drawing steps and a picture of this size allows \
             2147483648; use fewer strokes, a smaller scale or a smaller font"
        )
    );
}

#[test]
fn a_four_k_picture_allows_twice_the_memory_for_letters() {
    let mut rasterizer = fixture();
    let text = thirty_letters_over_each_other(0);
    let states = turned(&rasterizer, &text, 3.0);
    let refused = rasterizer
        .rasterize_animated(&text, &states)
        .map(drop)
        .expect_err("letters larger than the picture allows");
    assert!(
        matches!(
            refused,
            TextRasterError::LettersTooLarge { needed, allowed: 0x2000_0000 } if needed > 512 << 20
        ),
        "{refused:?}"
    );
}
