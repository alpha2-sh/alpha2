//! Detections by sample and by slot.

use crate::detect::Detection;

pub const SLOTS: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub time: i64,
    pub faces: Vec<Detection>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub points: Vec<(usize, Detection)>,
}
