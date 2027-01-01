//! Where the cues of a caption track's higher rows stand.

use std::collections::HashMap;
use std::sync::Arc;

use alpha2_eval::CaptionStack;
use alpha2_layout::TextAt;
use alpha2_media::CancelToken;
use alpha2_model::TextStyle;
use alpha2_render::RenderSize;
use alpha2_text::TextRasterizer;

use crate::TextError;
use crate::text::check_stop;

const MOST_KEPT_HEIGHTS: usize = 2 * alpha2_model::MAX_CAPTION_FILE_CUES;
const MOST_KEPT_STACKS: usize = 16;

pub(crate) fn grows_up(style: &TextStyle) -> bool {
    style.anchor.y >= 0.5
}

struct Shifts {
    stack: Arc<CaptionStack>,
    size: RenderSize,
    of_cues: HashMap<u32, f32>,
    last_used: u64,
}

#[derive(Default)]
pub(crate) struct CaptionShifts {
    heights: HashMap<u64, f32>,
    stacks: Vec<Shifts>,
}

impl CaptionShifts {
    pub(crate) fn clear(&mut self) {
        self.heights.clear();
        self.stacks.clear();
    }

    pub(crate) fn get(
        &self,
        stack: &Arc<CaptionStack>,
        cue: usize,
        size: RenderSize,
    ) -> Option<f32> {
        let held = self
            .stacks
            .iter()
            .find(|held| held.size == size && Arc::ptr_eq(&held.stack, stack))?;
        held.of_cues.get(&u32::try_from(cue).ok()?).copied()
    }

    pub(crate) fn prepare(
        &mut self,
        rasterizer: &TextRasterizer,
        (stack, cue): (&Arc<CaptionStack>, usize),
        size: RenderSize,
        frame: u64,
        stop: &CancelToken,
    ) -> Result<(), TextError> {
        let held = self
            .stacks
            .iter()
            .position(|held| held.size == size && Arc::ptr_eq(&held.stack, stack));
        let at = held.unwrap_or_else(|| {
            if self.stacks.len() >= MOST_KEPT_STACKS
                && let Some(oldest) = (0..self.stacks.len())
                    .filter(|&at| self.stacks[at].last_used < frame)
                    .min_by_key(|&at| self.stacks[at].last_used)
            {
                self.stacks.swap_remove(oldest);
            }
            self.stacks.push(Shifts {
                stack: Arc::clone(stack),
                size,
                of_cues: HashMap::new(),
                last_used: frame,
            });
            self.stacks.len() - 1
        });
        if self.heights.len() > MOST_KEPT_HEIGHTS {
            self.heights.clear();
        }
        let shifts = &mut self.stacks[at];
        shifts.last_used = frame;
        let heights = &mut self.heights;
        let mut height_of = |index: u32| {
            check_stop(stop)?;
            let cue = &stack.cues()[index as usize];
            let text = TextAt::new(&cue.text, alpha2_time::MediaTime::ZERO);
            let style = stack.style_of(cue);
            let picture = crate::text::picture(size);
            let key = alpha2_layout::text_key(&text, style, picture);
            if let Some(height) = heights.get(&key) {
                return Ok(*height);
            }
            let height = alpha2_layout::text_height(rasterizer, &text, style, picture)
                .map_err(TextError::Raster)?;
            heights.insert(key, height);
            Ok::<_, TextError>(height)
        };
        let Ok(cue) = u32::try_from(cue) else {
            return Ok(());
        };
        let mut waiting = vec![cue];
        while let Some(&cue) = waiting.last() {
            if shifts.of_cues.contains_key(&cue) {
                waiting.pop();
                continue;
            }
            let over = &stack.stacked()[cue as usize].over;
            let before = waiting.len();
            waiting.extend(
                over.iter()
                    .filter(|lower| !shifts.of_cues.contains_key(lower)),
            );
            if waiting.len() > before {
                continue;
            }
            waiting.pop();
            let (near, far) = sides(stack.style_of(&stack.cues()[cue as usize]));
            let mut shift = 0.0;
            if !over.is_empty() {
                let mut past = f32::NEG_INFINITY;
                for lower in over {
                    past = past.max(shifts.of_cues[lower] + far * height_of(*lower)?);
                }
                shift = past + near * height_of(cue)?;
            }
            shifts.of_cues.insert(cue, shift);
        }
        Ok(())
    }
}

fn sides(style: &TextStyle) -> (f32, f32) {
    let above = style.anchor.y;
    if grows_up(style) {
        (1.0 - above, above)
    } else {
        (above, 1.0 - above)
    }
}
