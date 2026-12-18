//! Editor services every surface exports: JSON text in, JSON text out, refusals as a message.

pub mod curves;
pub mod geometry;
pub mod time_curves;

use alpha2_geometry::CanvasSize;
use alpha2_time::MediaTime;

pub(crate) fn canvas(width: u32, height: u32) -> Result<CanvasSize, String> {
    if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
        return Err(format!(
            "a picture is 1 to 16384 pixels on each side, not {width}x{height}"
        ));
    }
    Ok(CanvasSize::new(width, height))
}

/// A picture size from JavaScript numbers, which must be whole and 1 to 16384 on each side.
///
/// # Errors
/// Refuses a side that is not finite, not whole, or out of range, with the numbers as given.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn canvas_size(width: f64, height: f64) -> Result<(u32, u32), String> {
    let fits =
        |value: f64| value.is_finite() && value.fract() == 0.0 && (1.0..=16_384.0).contains(&value);
    if !fits(width) || !fits(height) {
        return Err(format!(
            "a picture is 1 to 16384 pixels on each side, not {width}x{height}"
        ));
    }
    let size = canvas(width as u32, height as u32)?;
    Ok((size.width, size.height))
}

/// A count from a JavaScript number, which must be whole and within `u32`.
///
/// # Errors
/// Refuses a number that is not finite, not whole, negative, or past `u32::MAX`.
pub fn count(value: f64) -> Result<u32, String> {
    whole_u32(value)
        .ok_or_else(|| format!("a count is a whole number from 0 to 4294967295, not {value}"))
}

/// A frame rate term from a JavaScript number, which must be whole and within `u32`.
///
/// # Errors
/// Refuses a number that is not finite, not whole, negative, or past `u32::MAX`.
pub fn frame_rate_term(value: f64) -> Result<u32, String> {
    whole_u32(value).ok_or_else(|| {
        format!("a frame rate term is a whole number from 0 to 4294967295, not {value}")
    })
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn whole_u32(value: f64) -> Option<u32> {
    (value.is_finite() && value.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(&value))
        .then_some(value as u32)
}

pub(crate) fn aspect(size: CanvasSize) -> f64 {
    f64::from(size.width) / f64::from(size.height)
}

/// Ticks from a JavaScript number that is whole and within the safe-integer range.
///
/// # Errors
/// Refuses a number that is not finite, not whole, or beyond the safe-integer range.
#[allow(clippy::cast_possible_truncation)]
pub fn time(ticks: f64) -> Result<MediaTime, String> {
    if !ticks.is_finite() || ticks.fract() != 0.0 || ticks.abs() > 9.007_199_254_740_991e15 {
        return Err(format!("a time is a whole number of ticks, not {ticks}"));
    }
    Ok(MediaTime(ticks as i64))
}

pub(crate) fn to_text(value: &impl serde::Serialize) -> Result<String, String> {
    serde_json::to_string(value).map_err(|error| error.to_string())
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
