#![no_main]

use std::sync::Arc;

use alpha2_media::{EmojiPolicy, TextAlign};
use alpha2_text::{TextFill, TextFont, TextRasterRequest, TextRasterizer, check_font, face_count};
use libfuzzer_sys::fuzz_target;
use ttf_parser::{Face, GlyphId, OutlineBuilder};

#[derive(Default)]
struct Callbacks(u32);

impl OutlineBuilder for Callbacks {
    fn move_to(&mut self, _: f32, _: f32) {
        self.0 += 1;
    }
    fn line_to(&mut self, _: f32, _: f32) {
        self.0 += 1;
    }
    fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {
        self.0 += 1;
    }
    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
        self.0 += 1;
    }
    fn close(&mut self) {
        self.0 += 1;
    }
}

fn assert_outlines_are_bounded(bytes: &[u8], face_index: u32) {
    const CHARSTRING_STEPS: u32 = 1 << 16;
    const CALLBACKS_OF_COMPOSITE_POINTS: u32 = 3 << 17;
    let face = Face::parse(bytes, face_index).expect("a registered face parses");
    let most = if face.tables().glyf.is_some() {
        CALLBACKS_OF_COMPOSITE_POINTS
    } else {
        CHARSTRING_STEPS
    };
    for glyph in 0..face.number_of_glyphs().min(64) {
        let mut callbacks = Callbacks::default();
        face.outline_glyph(GlyphId(glyph), &mut callbacks);
        assert!(
            callbacks.0 <= most,
            "glyph {glyph}: {} callbacks",
            callbacks.0
        );
    }
}

// Any bytes register as a font or are refused, as `check_font` predicts, never panicking. A
// registered font draws a line of text within the time and memory limits of `scripts/fuzz.sh`.
fuzz_target!(|data: &[u8]| {
    let bytes: Arc<[u8]> = data.into();
    let faces = face_count(&bytes).min(4);
    for face_index in 0..faces {
        let checked = check_font(&bytes, face_index);
        let mut rasterizer = TextRasterizer::empty();
        let added = rasterizer.add_font(TextFont {
            family: "Fuzz".into(),
            bytes: Arc::clone(&bytes),
            face_index,
        });
        assert_eq!(
            checked.as_ref().map_err(ToString::to_string),
            added.as_ref().map_err(ToString::to_string)
        );
        if added.is_err() {
            continue;
        }
        assert_outlines_are_bounded(&bytes, face_index);
        let request = TextRasterRequest {
            text: "Ag Wy 1 \u{e000}\u{1f600} \u{ac00}".into(),
            font_size: 48.0,
            max_width: 0.0,
            line_height: 1.2,
            align: TextAlign::Start,
            fill: TextFill::Solid([255, 255, 255, 255]),
            emoji_policy: EmojiPolicy::Color,
            content_version: 1,
            strokes: Vec::new(),
            split_background: false,
            background: None,
            stroke_reach: 0.0,
            separate_characters: false,
            picture_pixels: 0,
            font_family: None,
            letter_spacing: 0.0,
            font_weight: 400,
            synthesize_bold: false,
            embolden: 0.0,
            clamp: None,
            spans: Vec::new(),
            advance_headroom: 1.0,
            animator_grouping: alpha2_text::ClusterGrouping::Character,
            animator_pivot: [0.5, 0.5],
            highlight: None,
        };
        let _ = rasterizer.rasterize(&request);
        let _ = rasterizer.rasterize(&TextRasterRequest {
            font_weight: 700,
            synthesize_bold: true,
            embolden: alpha2_text::MAX_EMBOLDEN,
            content_version: 2,
            ..request
        });
    }
});
