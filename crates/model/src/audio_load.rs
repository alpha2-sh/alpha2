//! How much audio effect state a project holds at once.
//!
//! [`crate::MAX_AUDIO_EFFECTS`] and [`crate::MAX_AUDIO_DELAY_MS`] bound the state a mixer
//! holds at one time, not across the whole timeline. The TypeScript validator measures the
//! same way.

use crate::audio::TICKS_PER_MS;
use crate::{AUDIO_EFFECT_STATE_MARGIN_MS, AudioEffect, AudioNode, Project};

/// The most audio effect state a project holds at once.
///
/// The master's, every bus's and every track's effects hold state throughout, and so does each
/// routing edge that waits for a longer path: an output, send or key read later than its
/// source's longest path holds the difference in lookahead as delay
/// ([`crate::AudioRouting::alignment`]). A clip's effects hold state from
/// [`crate::AUDIO_EFFECT_STATE_MARGIN_MS`] plus its own, its track's and every later lookahead
/// on its track's longest path short of the master's before its start (clamped at zero) to its
/// end, both ends inclusive, so a clip ending where another starts overlaps it. A clip with
/// pitch-preserving stretched audio ([`crate::Clip::stretches_audio`]) counts one effect more.
/// A project whose routing does not resolve counts no edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioEffectLoad {
    /// The most effects holding state at once.
    pub effects: usize,
    /// The earliest timeline position, in ticks, at which `effects` hold state.
    pub effects_at_ticks: i64,
    /// The most delay held at once, in ticks (120 per millisecond), summed from each effect's
    /// [`AudioEffect::delay_ticks`].
    pub delay_ticks: u64,
    /// The earliest timeline position, in ticks, at which `delay_ticks` is held.
    pub delay_at_ticks: i64,
}

impl AudioEffectLoad {
    /// [`Self::delay_ticks`] in milliseconds, rounded up.
    #[must_use]
    pub fn delay_ms(&self) -> u64 {
        self.delay_ticks.div_ceil(u64::from(TICKS_PER_MS))
    }
}

/// One end of the interval in which a clip's effects hold state.
struct Edge {
    at: i64,
    /// Whether the interval ends here; at one position, starts sort first.
    ends: bool,
    effects: usize,
    delay: u64,
}

impl Project {
    /// Measures the most audio effect state this project holds at once, which validation bounds
    /// by [`crate::MAX_AUDIO_EFFECTS`] and [`crate::MAX_AUDIO_DELAY_MS`]. O(n log n) in the clips
    /// with effects.
    #[must_use]
    pub fn audio_effect_load(&self) -> AudioEffectLoad {
        let chain = |effects: &[AudioEffect]| {
            (
                effects.len(),
                effects.iter().map(AudioEffect::delay_ticks).sum::<u64>(),
            )
        };
        let lookahead = |effects: &[AudioEffect]| {
            effects
                .iter()
                .map(AudioEffect::lookahead_ticks)
                .sum::<u64>()
        };
        let margin = u64::from(AUDIO_EFFECT_STATE_MARGIN_MS) * u64::from(TICKS_PER_MS);

        let (mut effects, mut delay) = chain(&self.audio.effects);
        for bus in &self.audio.buses {
            let (count, held) = chain(&bus.effects);
            effects += count;
            delay += held;
        }
        let master_lookahead = lookahead(&self.audio.effects);
        let routing = self.audio_routing().ok();
        let alignment = routing.as_ref().map(|routing| {
            routing.alignment(|node, from_effect| {
                let effects = match node {
                    None => &self.audio.effects,
                    Some(AudioNode::Track(track)) => &self.timeline.tracks[track].audio.effects,
                    Some(AudioNode::Bus(bus)) => &self.audio.buses[bus].effects,
                };
                lookahead(&effects[from_effect..])
            })
        });
        if let (Some(routing), Some(alignment)) = (&routing, &alignment) {
            for (edge, need) in routing.edges.iter().zip(&alignment.edge_needs) {
                delay += alignment.lead(edge.from) - need;
            }
        }
        let mut edges = Vec::new();
        for (position, track) in self.timeline.tracks.iter().enumerate() {
            let (count, held) = chain(&track.audio.effects);
            effects += count;
            delay += held;
            let path_lookahead = alignment.as_ref().map_or(0, |alignment| {
                alignment.track_leads[position] - master_lookahead
            });
            let track_lookahead = path_lookahead + lookahead(&track.audio.effects);
            for clip in &track.clips {
                // A stretched read holds state like one effect, without delay.
                let stretch = usize::from(clip.stretches_audio());
                if clip.audio.effects.is_empty() && stretch == 0 {
                    continue;
                }
                let (count, held) = chain(&clip.audio.effects);
                let count = count + stretch;
                let lead = track_lookahead + lookahead(&clip.audio.effects) + margin;
                let lead = i64::try_from(lead).unwrap_or(i64::MAX);
                let range = clip.timeline_range;
                edges.push(Edge {
                    at: range.start().ticks().saturating_sub(lead).max(0),
                    ends: false,
                    effects: count,
                    delay: held,
                });
                edges.push(Edge {
                    at: range.end().ticks(),
                    ends: true,
                    effects: count,
                    delay: held,
                });
            }
        }
        edges.sort_unstable_by_key(|edge| (edge.at, edge.ends));

        let mut load = AudioEffectLoad {
            effects,
            effects_at_ticks: 0,
            delay_ticks: delay,
            delay_at_ticks: 0,
        };
        for edge in edges {
            if edge.ends {
                effects -= edge.effects;
                delay -= edge.delay;
                continue;
            }
            effects += edge.effects;
            delay += edge.delay;
            if effects > load.effects {
                load.effects = effects;
                load.effects_at_ticks = edge.at;
            }
            if delay > load.delay_ticks {
                load.delay_ticks = delay;
                load.delay_at_ticks = edge.at;
            }
        }
        load
    }
}
