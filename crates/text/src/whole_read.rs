use std::collections::HashSet;
use std::ops::Range;

use alpha2_media::{EmojiPolicy, TextAlign};
use rustybuzz::ttf_parser;

use crate::TextRasterizer;
use crate::animated::ClusterGrouping;
use crate::font_check::{open_face, table_the_parser_reads};
use crate::fonts::{CheckedFont, Faces, LoadedFont};
use crate::outline::{Drawing, DrawingKey};
use crate::types::{TextFill, TextRasterError, TextRasterRequest};

const LINE_CHARACTERS: usize = 256;

const GLYPH_TABLES: [&[u8; 4]; 12] = [
    b"glyf", b"loca", b"CFF ", b"CFF2", b"fvar", b"avar", b"gvar", b"COLR", b"CPAL", b"CBLC",
    b"CBDT", b"sbix",
];

#[derive(Eq, Hash, PartialEq)]
struct Glyphs {
    tables: Vec<Option<Range<*const u8>>>,
    count: u16,
    units_per_em: u16,
    long_locations: bool,
}

/// Reads what text drawn with `faces`, the faces of one file, can make the text host read: every
/// glyph's outline and color form at the ends of the weight and italic axes and between them, and
/// a line of each face's own characters. It draws nothing and refuses nothing a drawing would
/// take, so a process of its own can find out whether a font file ends the one that draws it.
///
/// # Errors
/// The first face that cannot be drawn, and the error.
pub fn read_whole_font(faces: &[CheckedFont]) -> Result<(), (u32, TextRasterError)> {
    let mut read = HashSet::new();
    for checked in faces {
        let face_index = checked.font().face_index;
        let refused = |error| (face_index, error);
        let loaded = LoadedFont::parse(checked.clone()).map_err(refused)?;
        if read.insert(glyphs_of(checked).map_err(refused)?) {
            read_glyphs(&loaded).map_err(refused)?;
        }
        read_line(checked, &loaded);
    }
    Ok(())
}

fn glyphs_of(font: &CheckedFont) -> Result<Glyphs, TextRasterError> {
    let source = font.font();
    let face = open_face(&source.bytes, source.face_index).map_err(TextRasterError::InvalidFont)?;
    Ok(Glyphs {
        tables: GLYPH_TABLES
            .iter()
            .map(|tag| {
                table_the_parser_reads(face.raw_face(), ttf_parser::Tag::from_bytes(tag))
                    .map(<[u8]>::as_ptr_range)
            })
            .collect(),
        count: face.number_of_glyphs(),
        units_per_em: face.units_per_em(),
        long_locations: matches!(
            face.tables().head.index_to_location_format,
            ttf_parser::head::IndexToLocationFormat::Long
        ),
    })
}

fn weights(font: &LoadedFont) -> Vec<u16> {
    let (lightest, heaviest) = font.weights();
    let mut weights = vec![lightest, 400_u16.clamp(lightest, heaviest), heaviest];
    weights.dedup();
    weights
}

fn read_glyphs(font: &LoadedFont) -> Result<(), TextRasterError> {
    let fonts = std::slice::from_ref(font);
    let mut faces = Faces::new(fonts, weights(font)[0])?;
    for weight in weights(font) {
        for italic in [false, true] {
            faces.instance(0, weight, italic)?;
        }
    }
    for face in 0..faces.parsed.len() {
        for glyph in 0..faces.parsed[face].number_of_glyphs() {
            let drawing = |size: f32, policy| {
                std::hint::black_box(Drawing::of(
                    &faces,
                    DrawingKey {
                        face,
                        glyph,
                        shear: false,
                        bold: false,
                        embolden: 0,
                        size: size.to_bits(),
                        foreground: [255; 4],
                    },
                    policy,
                ));
            };
            drawing(1.0, EmojiPolicy::Monochrome);
            if faces.color[face] {
                drawing(1.0, EmojiPolicy::Color);
                let strike = |size| {
                    faces.parsed[face]
                        .glyph_raster_image(ttf_parser::GlyphId(glyph), size)
                        .map(|image| image.data.as_ptr())
                };
                if strike(1) != strike(u16::MAX) {
                    drawing(f32::from(u16::MAX), EmojiPolicy::Color);
                }
            }
        }
    }
    Ok(())
}

fn read_line(checked: &CheckedFont, font: &LoadedFont) {
    let mut text = String::new();
    let source = checked.font();
    if let Ok(face) = open_face(&source.bytes, source.face_index) {
        for table in face
            .tables()
            .cmap
            .into_iter()
            .flat_map(|cmap| cmap.subtables)
        {
            if table.is_unicode() {
                table.codepoints(|code| {
                    if text.chars().count() < LINE_CHARACTERS
                        && let Some(character) = char::from_u32(code)
                        && !character.is_control()
                    {
                        text.push(character);
                    }
                });
            }
        }
    }
    let mut rasterizer = TextRasterizer::empty();
    if rasterizer.add_checked_font(checked.clone()).is_err() {
        return;
    }
    for font_weight in weights(font) {
        let _ = rasterizer.measure(&TextRasterRequest {
            text: text.clone(),
            font_size: 16.0,
            max_width: 0.0,
            line_height: 1.2,
            align: TextAlign::Start,
            fill: TextFill::Solid([255; 4]),
            emoji_policy: EmojiPolicy::Color,
            content_version: 0,
            strokes: Vec::new(),
            background: None,
            stroke_reach: 0.0,
            separate_characters: false,
            picture_pixels: 0,
            split_background: false,
            font_family: None,
            letter_spacing: 0.0,
            font_weight,
            synthesize_bold: false,
            embolden: 0.0,
            clamp: None,
            spans: Vec::new(),
            advance_headroom: 1.0,
            animator_grouping: ClusterGrouping::Character,
            animator_pivot: [0.5, 0.5],
            highlight: None,
        });
    }
}

#[cfg(test)]
#[path = "whole_read_tests.rs"]
mod tests;
