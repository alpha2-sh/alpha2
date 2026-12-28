//! The JSON forms client-side extractors speak, on every surface that hosts one.

use alpha2_model::{DataInterval, DataWord};
use alpha2_time::MediaTime;
use serde_json::{Value, json};

use super::{Emit, ExtractSession, RunContext};

const SAMPLE_FIELDS: [&str; 3] = ["output", "time", "values"];
const WORD_FIELDS: [&str; 5] = ["output", "start", "end", "text", "speaker"];
const INTERVAL_FIELDS: [&str; 5] = ["output", "start", "end", "label", "score"];

/// An emit as clients write it, `{ output, time, values }` for samples (`null` a lost channel),
/// `{ output, start, end, text, speaker? }` for words, and for intervals
/// `{ output, start, end, label?, score? }`.
///
/// `values` selects the sample shape and `text` the word shape. A field outside the shape, or a
/// present field of the wrong type, is refused; `null` reads as an absent optional field.
///
/// # Errors
/// What is missing, mistyped or not a field of the shape.
pub fn emit_from_json(value: &Value) -> Result<Emit, String> {
    let fields = value.as_object().ok_or("an emit is an object")?;
    let (shape, known) = if fields.contains_key("values") {
        ("a sample", &SAMPLE_FIELDS[..])
    } else if fields.contains_key("text") {
        ("a word", &WORD_FIELDS[..])
    } else {
        ("an interval", &INTERVAL_FIELDS[..])
    };
    if let Some(key) = fields.keys().find(|key| !known.contains(&key.as_str())) {
        return Err(format!("`{key}` is not a field of {shape} emit"));
    }
    let output = match fields.get("output") {
        Some(Value::String(output)) => output.clone(),
        Some(_) => return Err("`output` is a string".to_owned()),
        None => return Err("an emit needs `output`".to_owned()),
    };
    let tick = |name: &str| {
        fields
            .get(name)
            .and_then(Value::as_i64)
            .map(MediaTime)
            .ok_or_else(|| format!("{shape} needs an integer `{name}`"))
    };
    let optional_text = |name: &str| match fields.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(format!("`{name}` is a string or null")),
    };
    if let Some(values) = fields.get("values") {
        let time = tick("time")?;
        let values = values
            .as_array()
            .ok_or("`values` is an array")?
            .iter()
            .map(|value| match value {
                Value::Null => Ok(None),
                #[allow(clippy::cast_possible_truncation)]
                Value::Number(number) => number
                    .as_f64()
                    .map(|number| Some(number as f32))
                    .ok_or("a value is a number or null"),
                _ => Err("a value is a number or null"),
            })
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(Emit::Sample {
            output,
            time,
            values,
        });
    }
    let start = tick("start")?;
    let end = tick("end")?;
    if let Some(text) = fields.get("text") {
        let text = text.as_str().ok_or("`text` is a string")?.to_owned();
        return Ok(Emit::Word {
            output,
            word: DataWord {
                start,
                end,
                text,
                speaker: optional_text("speaker")?,
            },
        });
    }
    #[allow(clippy::cast_possible_truncation)]
    let score = match fields.get("score") {
        None | Some(Value::Null) => None,
        Some(Value::Number(score)) => score.as_f64().map(|score| score as f32),
        Some(_) => return Err("`score` is a number or null".to_owned()),
    };
    Ok(Emit::Interval {
        output,
        interval: DataInterval {
            start,
            end,
            label: optional_text("label")?,
            score,
        },
    })
}

/// The run context as clients are told it at `begin`.
#[must_use]
pub fn client_context_json(context: &RunContext) -> Value {
    json!({
        "params": context.params,
        "range": context.range,
        "passes": context.passes,
        "from": context.from,
        "video": context.video.map(|(size, format)| json!({ "size": size, "format": format })),
        "audio": context.audio.map(|(rate, channels, block)| json!({ "rate": rate, "channels": channels, "blockFrames": block })),
        "frameRate": context.frame_rate,
    })
}

/// A run's progress as every surface reports it: the `stage` it is in, the `pass` that
/// concerns, and that pass's `completed`, `total`, `covered` and `span`.
#[must_use]
pub fn progress_json(session: &ExtractSession) -> Value {
    let (stage, pass) = session.stage();
    let progress = session.progress()[pass];
    json!({
        "stage": stage.name(),
        "pass": pass,
        "completed": progress.completed,
        "total": progress.total,
        "covered": progress.covered,
        "span": progress.span,
    })
}
