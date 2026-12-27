//! Compose and its templates on the device, with the functions the other hosts use.

use alpha2_compose::TextFont;
use alpha2_compose::diagnose::{SpecOptions, TemplateOptions};

use crate::{Alpha2Error, FontFile};

/// A compose error as `INVALID_INPUT`, its one problem `path: problem`.
fn refused(error: &alpha2_compose::ComposeError) -> Alpha2Error {
    Alpha2Error::InvalidInput {
        problems: vec![error.to_string()],
    }
}

fn faces(fonts: Vec<FontFile>) -> Vec<TextFont> {
    fonts
        .into_iter()
        .enumerate()
        .map(|(index, font)| TextFont {
            family: alpha2_text::font_family(&font.bytes, font.face_index)
                .unwrap_or_else(|| format!("font {index}")),
            bytes: font.bytes.into(),
            face_index: font.face_index,
        })
        .collect()
}

/// The files a compose spec names, as JSON `{"media": [{path, kind}], "texts": [path]}`.
///
/// # Errors
/// `InvalidInput` naming where the spec does not parse.
#[uniffi::export]
pub fn compose_requirements(spec_json: String) -> Result<String, Alpha2Error> {
    alpha2_compose::requirements_json(&spec_json).map_err(|error| refused(&error))
}

/// A compose spec compiled with facts about its files, as JSON
/// `{"project", "assets", "loudness", "warnings"}`. Text is measured with `fonts`, the face
/// each names.
///
/// # Errors
/// `InvalidInput` naming where the spec or facts do not compile.
#[uniffi::export]
pub fn compose_compile(
    spec_json: String,
    facts_json: String,
    fonts: Vec<FontFile>,
) -> Result<String, Alpha2Error> {
    let fonts = faces(fonts);
    alpha2_compose::compile_json(&spec_json, &facts_json, &fonts).map_err(|error| refused(&error))
}

/// A template bound to its data, or a spec with its template nodes expanded, as JSON.
/// `options_json` is `{"theme"?, "templates"?}`.
///
/// # Errors
/// `InvalidInput` naming where the template, data or options do not bind.
#[uniffi::export]
pub fn compose_bind(
    document_json: String,
    data_json: String,
    options_json: String,
) -> Result<String, Alpha2Error> {
    alpha2_compose::bind_json(&document_json, &data_json, &options_json)
        .map_err(|error| refused(&error))
}

/// A template's data as a JSON Schema.
///
/// # Errors
/// `InvalidInput` for a template that does not parse.
#[uniffi::export]
pub fn compose_data_schema(template_json: String) -> Result<String, Alpha2Error> {
    alpha2_compose::data_schema_json(&template_json).map_err(|error| refused(&error))
}

/// A template's problems as a JSON list of diagnostics (codes `template.*`); `data_json` may be
/// empty for none.
///
/// # Errors
/// `InvalidInput` for text that is not JSON.
#[uniffi::export]
pub fn compose_lint(
    template_json: String,
    data_json: String,
    options_json: String,
) -> Result<String, Alpha2Error> {
    alpha2_compose::lint_json(&template_json, &data_json, &options_json)
        .map_err(|error| refused(&error))
}

/// Every problem in a compose spec given as text, as the diagnostics report's JSON.
/// `options_json` is `{fix?, text?, excerpt?, limit?, facts?, templates?, theme?}`, or empty for
/// none; text that must fit is measured with `fonts`, the face each names.
///
/// # Errors
/// `InvalidInput` for options that do not parse.
#[uniffi::export]
pub fn diagnose_spec(
    spec_json: String,
    options_json: String,
    fonts: Vec<FontFile>,
) -> Result<String, Alpha2Error> {
    let mut options: SpecOptions =
        serde_json::from_str(or_none(&options_json)).map_err(|error| refused_options(&error))?;
    options.fonts = faces(fonts);
    report_json(&alpha2_compose::diagnose_spec(&spec_json, &options))
}

/// Every problem in a compose template given as text, as the diagnostics report's JSON.
/// `options_json` is `{fix?, text?, excerpt?, limit?, data?, templates?}`, or empty for none.
///
/// # Errors
/// `InvalidInput` for options that do not parse.
#[uniffi::export]
pub fn diagnose_template(
    template_json: String,
    options_json: String,
) -> Result<String, Alpha2Error> {
    let options: TemplateOptions =
        serde_json::from_str(or_none(&options_json)).map_err(|error| refused_options(&error))?;
    report_json(&alpha2_compose::diagnose_template(&template_json, &options))
}

fn or_none(json: &str) -> &str {
    if json.trim().is_empty() { "{}" } else { json }
}

fn refused_options(error: &serde_json::Error) -> Alpha2Error {
    Alpha2Error::invalid(format!("options: {error}"))
}

fn report_json(report: &alpha2_diagnose::Report) -> Result<String, Alpha2Error> {
    serde_json::to_string(report).map_err(|error| Alpha2Error::Failed {
        details: None,
        code: "INTERNAL".into(),
        reason: error.to_string(),
    })
}

/// The 1st-party `alpha2/` templates, as a JSON list.
#[uniffi::export]
#[must_use]
pub fn compose_templates() -> String {
    alpha2_compose::templates_json()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_template_binds_and_compiles_on_the_device() {
        let template = r#"{"template": {"id": "acme/t", "version": 1}, "params": [{"name": "t", "type": "text"}], "duration": 1, "body": {"type": "alpha2/circle-reveal", "with": {"content": {"type": "text", "text": {"$param": "t"}}}}}"#;
        let spec = compose_bind(
            template.to_owned(),
            r#"{"t": "Hi"}"#.to_owned(),
            "{}".to_owned(),
        )
        .expect("binds");
        let compiled = compose_compile(spec, "{}".to_owned(), Vec::new()).expect("compiles");
        assert!(compiled.contains("\"schema_version\":1"));
        let refused = compose_bind(template.to_owned(), "{}".to_owned(), "{}".to_owned())
            .expect_err("t is required");
        assert!(
            matches!(refused, Alpha2Error::InvalidInput { problems } if problems[0].starts_with("data.t:"))
        );
    }

    const REGULAR: &[u8] = include_bytes!("../../../tests/fonts/Alpha2FixtureStyles.ttf");
    const BOLD: &[u8] = include_bytes!("../../../tests/fonts/Alpha2FixtureStylesBold.ttf");

    fn collection(fonts: &[&[u8]]) -> Vec<u8> {
        let word = |value: usize| u32::try_from(value).expect("fits").to_be_bytes();
        let mut file = [b"ttcf".as_slice(), &[0, 1, 0, 0], &word(fonts.len())].concat();
        let mut start = file.len() + 4 * fonts.len();
        let mut faces = Vec::new();
        for font in fonts {
            let mut font = font.to_vec();
            font.resize(font.len().next_multiple_of(4), 0);
            for table in 0..usize::from(u16::from_be_bytes([font[4], font[5]])) {
                let at = 12 + 16 * table + 8;
                let offset = u32::from_be_bytes(font[at..at + 4].try_into().expect("four bytes"));
                font[at..at + 4].copy_from_slice(&word(offset as usize + start));
            }
            file.extend(word(start));
            start += font.len();
            faces.extend(font);
        }
        file.extend(faces);
        file
    }

    fn picture_places(font: FontFile) -> (f64, f64) {
        let spec = r#"{"canvas": {"width": 1920, "height": 1080}, "duration": 1, "body":
            {"type": "box", "flex_direction": "row", "children": [
                {"type": "text", "text": "TITLE", "font_size": 100},
                {"box": {"width": "200px", "height": "200px", "flex_shrink": 0},
                 "node": {"type": "media", "path": "logo.png"}}]}}"#;
        let facts = r#"{"media": {"logo.png": {"width": 200, "height": 200}}, "texts": {}}"#;
        let compiled =
            compose_compile(spec.into(), facts.into(), vec![font.clone()]).expect("compiles");
        let compiled: serde_json::Value = serde_json::from_str(&compiled).expect("JSON");
        let sources = compiled["project"]["sources"].as_array().expect("sources");
        let logo = sources
            .iter()
            .find(|source| source["locator"] == "logo.png")
            .expect("the picture's source");
        let layout = sources
            .iter()
            .find(|source| !source["generator"]["root"].is_null())
            .expect("the box's layout");
        let tracks = compiled["project"]["timeline"]["tracks"]
            .as_array()
            .expect("tracks");
        let picture = tracks
            .iter()
            .filter_map(|track| track["clips"].as_array())
            .flatten()
            .find(|clip| clip["source_id"] == logo["id"])
            .expect("the picture");
        let center = picture["visual"]["position"]["value"]["x"]
            .as_f64()
            .expect("a place");
        let engine = crate::Alpha2::new(crate::EngineConfig::default());
        engine.set_fonts(vec![font]).expect("fonts");
        let measured = engine
            .measure_layout(layout["generator"].to_string(), 1920, 1080, 0.0, None, None)
            .expect("measures");
        let measured: serde_json::Value = serde_json::from_str(&measured).expect("JSON");
        let place = measured["nodes"]
            .as_array()
            .expect("nodes")
            .last()
            .expect("the place");
        let left = place["border"]["left"].as_f64().expect("an edge") * 1920.0;
        (center * 1920.0 - 100.0, left)
    }

    #[test]
    fn a_picture_beside_text_is_placed_for_the_face_a_font_names() {
        let (placed, drawn) = picture_places(FontFile {
            bytes: collection(&[REGULAR, BOLD]),
            face_index: 1,
        });
        assert!((placed - drawn).abs() < 0.5, "{placed} for {drawn}");
    }

    #[test]
    fn control_a_picture_beside_text_is_placed_for_the_first_face_and_for_a_single_font() {
        for (bytes, expected) in [
            (collection(&[REGULAR, BOLD]), 300.0),
            (REGULAR.to_vec(), 300.0),
            (BOLD.to_vec(), 320.0),
        ] {
            let (placed, drawn) = picture_places(FontFile {
                bytes,
                face_index: 0,
            });
            assert!((placed - expected).abs() < 0.5, "{placed} for {expected}");
            assert!((drawn - expected).abs() < 0.5, "{drawn} for {expected}");
        }
    }
}
