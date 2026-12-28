//! The byte budget of decoded source frames, which the host may lower while work runs, as an app
//! does when the system warns it of memory pressure.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use alpha2_os::MemoryCapacity;
use alpha2_render::RenderSize;

/// Fewest bytes a budget halves to. A cache following the budget keeps at least its last frame's
/// working set on top of this ([`super::SourceFrameCache::follow`]), so the floor only bounds
/// how much a run of memory warnings can take, not what a frame of any size needs.
pub const MIN_FRAME_BYTES: u64 = 32 << 20;

/// A shared byte budget for one export, still run or preview. Clones see the same budget; the
/// work reads it before every frame and evicts to fit.
#[derive(Clone, Debug)]
pub struct FrameBudget(Arc<Shared>);

#[derive(Debug)]
struct Shared {
    bytes: AtomicU64,
    halvings: AtomicU32,
}

const KEPT_FRAMES: u64 = 4;
const LOW_MEMORY_KEPT_FRAMES: u64 = 2;
const LOW_MEMORY_KEPT_BYTES: u64 = 96 << 20;

/// Bytes of finished pictures a renderer keeps for later frames of `size` in `format`
/// ([`alpha2_render::Renderer::set_result_cache_budget`]): four output frames.
#[must_use]
pub fn result_cache_bytes(size: RenderSize, format: wgpu::TextureFormat) -> u64 {
    KEPT_FRAMES * frame_bytes(size, format)
}

fn frame_bytes(size: RenderSize, format: wgpu::TextureFormat) -> u64 {
    let texel = u64::from(format.block_copy_size(None).unwrap_or(8));
    u64::from(size.width) * u64::from(size.height) * texel
}

impl FrameBudget {
    /// A budget of `bytes`, never below [`MIN_FRAME_BYTES`].
    #[must_use]
    pub fn new(bytes: u64) -> Self {
        Self(Arc::new(Shared {
            bytes: AtomicU64::new(bytes.max(MIN_FRAME_BYTES)),
            halvings: AtomicU32::new(0),
        }))
    }

    /// A quarter of the memory `capacity` leaves this process, at most `ceiling`. Without a
    /// figure for it, `ceiling`.
    #[must_use]
    pub fn of_memory(capacity: &MemoryCapacity, ceiling: u64) -> Self {
        Self::new(
            capacity
                .headroom()
                .map_or(ceiling, |free| (free / 4).min(ceiling)),
        )
    }

    /// The budget now.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.0.bytes.load(Ordering::Acquire)
    }

    /// Bytes of finished pictures work on a phone keeps for later frames of `size` in `format`:
    /// [`result_cache_bytes`], but at most the larger of two output frames and 96 MiB, halved
    /// with every [`Self::halve`].
    #[must_use]
    pub fn result_cache_bytes(&self, size: RenderSize, format: wgpu::TextureFormat) -> u64 {
        let most = LOW_MEMORY_KEPT_BYTES.max(LOW_MEMORY_KEPT_FRAMES * frame_bytes(size, format));
        result_cache_bytes(size, format)
            .min(most)
            .checked_shr(self.0.halvings.load(Ordering::Acquire))
            .unwrap_or(0)
    }

    /// Halves the budget, down to [`MIN_FRAME_BYTES`].
    pub fn halve(&self) {
        let _ = self
            .0
            .bytes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |bytes| {
                Some((bytes / 2).max(MIN_FRAME_BYTES))
            });
        self.0.halvings.fetch_add(1, Ordering::AcqRel);
    }

    /// Whether work other than this handle still holds the budget.
    #[must_use]
    pub fn is_shared(&self) -> bool {
        Arc::strong_count(&self.0) > 1
    }
}

#[cfg(test)]
mod tests {
    use super::{FrameBudget, MIN_FRAME_BYTES, result_cache_bytes};
    use alpha2_os::MemoryCapacity;
    use alpha2_render::RenderSize;

    #[test]
    fn a_budget_takes_a_quarter_of_the_headroom_up_to_its_ceiling_and_halves_to_the_floor() {
        let capacity = MemoryCapacity {
            available_bytes: Some(1 << 30),
            ..MemoryCapacity::default()
        };
        assert_eq!(
            FrameBudget::of_memory(&capacity, 1 << 30).bytes(),
            256 << 20
        );
        assert_eq!(
            FrameBudget::of_memory(&capacity, 64 << 20).bytes(),
            64 << 20
        );
        let unknown = FrameBudget::of_memory(&MemoryCapacity::default(), 512 << 20);
        assert_eq!(unknown.bytes(), 512 << 20);
        let shared = unknown.clone();
        assert!(unknown.is_shared());
        for _ in 0..8 {
            shared.halve();
        }
        assert_eq!(unknown.bytes(), MIN_FRAME_BYTES);
        drop(shared);
        assert!(!unknown.is_shared());
        assert_eq!(FrameBudget::new(0).bytes(), MIN_FRAME_BYTES);
    }

    #[test]
    fn kept_pictures_are_four_frames_up_to_a_cap_and_halve_with_the_budget() {
        let half_float = wgpu::TextureFormat::Rgba16Float;
        let size = |width, height| RenderSize::new(width, height).expect("size");
        let budget = FrameBudget::new(1 << 30);
        for (size, bytes) in [
            (size(1280, 720), 4 * 1280 * 720 * 8),
            (size(1920, 1080), 4 * 1920 * 1080 * 8),
            (size(2560, 1440), 96 << 20),
            (size(3840, 2160), 2 * 3840 * 2160 * 8),
        ] {
            assert_eq!(budget.result_cache_bytes(size, half_float), bytes);
            let halved = FrameBudget::new(1 << 30);
            halved.halve();
            assert_eq!(halved.result_cache_bytes(size, half_float), bytes / 2);
        }
        assert_eq!(
            result_cache_bytes(size(1920, 1080), wgpu::TextureFormat::Rgba8Unorm),
            4 * 1920 * 1080 * 4
        );
    }
}
