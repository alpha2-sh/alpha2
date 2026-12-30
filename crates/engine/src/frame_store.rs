//! Bounded cache of prepared source frames keyed by source and request time.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use alpha2_media::SourceId;
use alpha2_render::{CpuSource, PendingSourceWork, RenderCacheKey, SourceView};
use alpha2_time::MediaTime;

use crate::{Following, FollowingFrame, FrameProvider};

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// A store entry the renderer can sample.
pub trait StoredFrame {
    /// The picture, for the renderer.
    fn view(&self) -> SourceView<'_>;

    /// Work that must run before the picture is read; `None` for a ready one.
    fn pending_work(&self) -> Option<&PendingSourceWork> {
        None
    }
}

impl StoredFrame for CpuSource {
    fn view(&self) -> SourceView<'_> {
        SourceView::cpu(self)
    }
}

impl<T: StoredFrame> FrameProvider for FrameStore<T> {
    fn texture_for(&self, source: &SourceId, time: MediaTime) -> Option<SourceView<'_>> {
        self.get(source.as_str(), time.ticks())
            .map(StoredFrame::view)
    }

    fn source_key(&self, source: &SourceId, time: MediaTime) -> Option<RenderCacheKey> {
        let generation = self.generation(source.as_str(), time.ticks())?;
        Some(upload_key(source.as_str(), generation))
    }

    fn following_for(&self, source: &SourceId, time: MediaTime) -> Following<'_> {
        let key = (source.as_str().to_owned(), time.ticks());
        match self.following.get(&key) {
            Some(Followed::Last) => Following::Last,
            Some(Followed::Frame {
                entry,
                presented_at,
                at,
            }) => Following::Frame(FollowingFrame {
                view: entry.value.view(),
                key: Some(upload_key(source.as_str(), entry.generation)),
                pending: entry.value.pending_work(),
                presented_at: MediaTime(*presented_at),
                at: MediaTime(*at),
            }),
            None if !self.frames.contains_key(&key) && self.images.contains_key(&key.0) => {
                Following::Last
            }
            None => Following::Pending,
        }
    }

    fn pending_source_work(
        &self,
        source: &SourceId,
        time: MediaTime,
    ) -> Option<&PendingSourceWork> {
        self.get(source.as_str(), time.ticks())
            .and_then(StoredFrame::pending_work)
    }
}

fn upload_key(source: &str, generation: u64) -> RenderCacheKey {
    let mut hash = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(&(source, generation), &mut hash);
    RenderCacheKey::source(std::hash::Hasher::finish(&hash))
}

struct Entry<T> {
    value: Arc<T>,
    generation: u64,
    presented_at: Option<i64>,
}

enum Followed<T> {
    Last,
    Frame {
        entry: Entry<T>,
        presented_at: i64,
        at: i64,
    },
}

impl<T> Followed<T> {
    const fn entry(&self) -> Option<&Entry<T>> {
        match self {
            Self::Last => None,
            Self::Frame { entry, .. } => Some(entry),
        }
    }
}

/// Which of the two frames a key holds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeptFrame {
    /// The frame presented at the key's time.
    Presented,
    /// The frame after it.
    Following,
}

/// The presentation times of a key's frame and of the frame after it, in ticks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FramePair {
    /// When the key's frame is presented.
    pub presented_at: i64,
    /// When the frame after it is presented.
    pub at: i64,
}

impl<T> Entry<T> {
    fn new(value: T, presented_at: Option<i64>) -> Self {
        Self {
            value: Arc::new(value),
            generation: NEXT_GENERATION.fetch_add(1, Ordering::Relaxed),
            presented_at,
        }
    }

    fn shared(&self) -> Self {
        Self {
            value: Arc::clone(&self.value),
            generation: self.generation,
            presented_at: self.presented_at,
        }
    }
}

/// Most timestamped frame keys kept, aliases included.
const MAX_VIDEO_FRAMES: usize = 512;
/// Most time-independent images kept.
const MAX_IMAGES: usize = 128;
/// Most replaced entries kept for the host to release.
const MAX_RETIRED: usize = 128;
/// Default byte budget across live, image, and retired generations: 64 `Rgba16Float` frames at
/// 1080p, 16 at 4K. The count limit alone would allow about 8.5 GB at 1080p.
pub const DEFAULT_VIDEO_FRAME_BYTES: u64 = 1 << 30;

/// An upload refused because the pinned working set would outgrow its limit
/// ([`FrameStore::set_working_set_limit`]). The store is unchanged.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkingSetOverBudget {
    /// Bytes of the other pinned frames the store holds.
    pub held: u64,
    /// Bytes of the refused frame.
    pub requested: u64,
    /// The store's limit for a working set.
    pub limit: u64,
    /// Pictures of the working set so far, the refused one included.
    pub sources: usize,
}

impl WorkingSetOverBudget {
    /// Minimum the working set needs: the pinned frames held plus this one.
    #[must_use]
    pub const fn needed(&self) -> u64 {
        self.held.saturating_add(self.requested)
    }
}

struct HeldFrame {
    time: i64,
    keys: HashSet<(String, i64)>,
}

/// Timestamped video frames and explicitly registered, time-independent images.
pub struct FrameStore<T> {
    frames: HashMap<(String, i64), Entry<T>>,
    following: HashMap<(String, i64), Followed<T>>,
    images: HashMap<String, Entry<T>>,
    retired: HashMap<u64, Entry<T>>,
    /// Keys (source, time) of the pinned working set ([`Self::pin`]).
    pinned_frames: HashSet<(String, i64)>,
    held: Option<HeldFrame>,
    /// The generations the last [`Self::unpin`] released, and their bytes.
    last_working_set: (HashSet<u64>, u64),
    size: fn(&T) -> u64,
    video_byte_budget: u64,
    working_set_limit: Option<u64>,
}

impl<T> Default for FrameStore<T> {
    fn default() -> Self {
        Self::sized(|_| 0, u64::MAX)
    }
}

impl<T> FrameStore<T> {
    /// A store that measures each value with `size` and keeps at most `video_byte_budget` bytes.
    ///
    /// The budget counts every retained generation once, retired entries and images included.
    /// Eviction releases only cache ownership; submitted work owns its GPU resources.
    ///
    /// A newly inserted frame may exceed the budget alone so it can be presented, in which case
    /// no other unpinned generation is kept. A pinned working set is held to its own limit
    /// ([`Self::set_working_set_limit`]).
    #[must_use]
    pub fn sized(size: fn(&T) -> u64, video_byte_budget: u64) -> Self {
        Self {
            frames: HashMap::new(),
            following: HashMap::new(),
            images: HashMap::new(),
            retired: HashMap::new(),
            pinned_frames: HashSet::new(),
            held: None,
            last_working_set: (HashSet::new(), 0),
            size,
            video_byte_budget,
            working_set_limit: None,
        }
    }

    /// Changes the byte budget, evicting oldest generations at once to fit.
    pub fn set_video_byte_budget(&mut self, bytes: u64) {
        self.video_byte_budget = bytes;
        self.enforce_video_budget(None);
    }

    /// Lets one frame's pinned working set hold up to `bytes`, past the byte budget, which then
    /// bounds only the generations the frame does not show. A store without its own limit holds
    /// the working set to the budget.
    pub fn set_working_set_limit(&mut self, bytes: u64) {
        self.working_set_limit = Some(bytes);
    }

    /// The most bytes a pinned working set may hold.
    #[must_use]
    pub fn working_set_limit(&self) -> u64 {
        self.working_set_limit.unwrap_or(self.video_byte_budget)
    }

    #[cfg(test)]
    pub(crate) fn video_bytes(&self) -> u64 {
        let mut counted = HashSet::new();
        self.frames
            .values()
            .chain(self.following.values().filter_map(Followed::entry))
            .filter(|entry| counted.insert(entry.generation))
            .fold(0_u64, |total, entry| {
                total.saturating_add((self.size)(entry.value.as_ref()))
            })
    }

    /// Pins the working set of the frame being made: the frames at `keys` (source and time), the
    /// frames after them the keys hold, and each source's image, which answers a time with no
    /// exact frame. Replaces earlier pins, but not a held frame's ([`Self::hold`]).
    ///
    /// Until [`Self::unpin`], neither the budget nor the count limits evict a pinned generation,
    /// and an upload or alias that would push the pinned set over
    /// [`Self::working_set_limit`] is refused. A one-frame working set may exceed it, as any
    /// newest upload may.
    pub fn pin(&mut self, keys: impl IntoIterator<Item = (String, i64)>) {
        self.pinned_frames.clear();
        self.pinned_frames.extend(keys);
    }

    /// Pins the working set of the frame at output time `time` as [`Self::pin`] does, until that
    /// frame is drawn ([`Self::unpin_drawn`]) or another is held. Replaces every earlier pin.
    pub fn hold(&mut self, time: i64, keys: impl IntoIterator<Item = (String, i64)>) {
        self.pinned_frames.clear();
        self.held = Some(HeldFrame {
            time,
            keys: keys.into_iter().collect(),
        });
    }

    /// Drops every pin, a held frame's too, leaving every generation to the budget again, which
    /// takes those of this working set last.
    pub fn unpin(&mut self) {
        let pinned = self.pinned_generations(None, None);
        let bytes = self.generation_bytes(&pinned);
        self.last_working_set = (pinned, bytes);
        self.pinned_frames.clear();
        self.held = None;
    }

    /// [`Self::unpin`] once the frame at output time `time` is drawn, which keeps the pins of a
    /// frame held for another time.
    pub fn unpin_drawn(&mut self, time: i64) {
        let waiting = self.held.take_if(|held| held.time != time);
        self.unpin();
        self.held = waiting;
    }

    fn pinned_keys(&self) -> impl Iterator<Item = &(String, i64)> {
        self.pinned_frames
            .iter()
            .chain(self.held.iter().flat_map(|held| &held.keys))
    }

    fn is_pinned(&self, key: &(String, i64)) -> bool {
        self.pinned_frames.contains(key)
            || self
                .held
                .as_ref()
                .is_some_and(|held| held.keys.contains(key))
    }

    /// Bytes and number of the pictures the store holds of the pinned working set.
    #[must_use]
    pub fn working_set(&self) -> (u64, usize) {
        let pinned = self.pinned_generations(None, None);
        (self.generation_bytes(&pinned), pinned.len())
    }

    /// Bytes of the working set the last [`Self::unpin`] released: what one output frame needed,
    /// which a host lowering the budget under memory pressure keeps room for.
    #[must_use]
    pub const fn last_working_set_bytes(&self) -> u64 {
        self.last_working_set.1
    }

    /// The generations the pinned working set looks up, as [`Self::get`] would answer, except
    /// for what an upload is about to replace (the frame at `frame` or the image of `image`).
    fn pinned_generations(
        &self,
        frame: Option<&(String, i64)>,
        image: Option<&str>,
    ) -> HashSet<u64> {
        let mut pinned: HashSet<u64> = self
            .pinned_keys()
            .filter(|key| Some(*key) != frame)
            .filter_map(|key| match self.frames.get(key) {
                Some(entry) => Some(entry.generation),
                None if Some(key.0.as_str()) == image => None,
                None => self.images.get(&key.0).map(|entry| entry.generation),
            })
            .collect();
        if !self.following.is_empty() {
            pinned.extend(
                self.pinned_keys()
                    .filter_map(|key| self.following.get(key)?.entry())
                    .map(|entry| entry.generation),
            );
        }
        pinned
    }

    /// Whether `source`'s image is pinned, because a pinned key of that source has no exact
    /// frame.
    fn image_pinned(&self, source: &str) -> bool {
        self.pinned_keys()
            .any(|key| key.0 == source && !self.frames.contains_key(key))
    }

    /// Bytes of the generations in `generations`, each counted once.
    fn generation_bytes(&self, generations: &HashSet<u64>) -> u64 {
        let mut counted = HashSet::new();
        self.frames
            .values()
            .chain(self.images.values())
            .chain(self.following.values().filter_map(Followed::entry))
            .filter(|entry| generations.contains(&entry.generation))
            .filter(|entry| counted.insert(entry.generation))
            .fold(0_u64, |total, entry| {
                total.saturating_add((self.size)(entry.value.as_ref()))
            })
    }

    fn admit_pinned(
        &self,
        others: &HashSet<u64>,
        generation: Option<u64>,
        requested: u64,
    ) -> Result<(), WorkingSetOverBudget> {
        if others.is_empty() || generation.is_some_and(|generation| others.contains(&generation)) {
            return Ok(());
        }
        let held = self.generation_bytes(others);
        let limit = self.working_set_limit();
        if held.saturating_add(requested) > limit {
            return Err(WorkingSetOverBudget {
                held,
                requested,
                limit,
                sources: others.len() + 1,
            });
        }
        Ok(())
    }

    fn enforce_video_budget(&mut self, keep: Option<u64>) {
        let pinned = self.pinned_generations(None, None);
        while self.retained_bytes(self.size) > self.video_byte_budget {
            let oldest = self
                .generations()
                .into_iter()
                .filter(|generation| Some(*generation) != keep && !pinned.contains(generation))
                .min_by_key(|generation| {
                    (self.last_working_set.0.contains(generation), *generation)
                });
            let Some(oldest) = oldest else {
                break;
            };
            self.release_generation(oldest);
        }
    }

    /// Stores a frame at `key` and returns its new generation. A frame already at `key` is
    /// retired with the frame after it the key held, and older unpinned generations are evicted
    /// to fit the budget.
    ///
    /// # Errors
    /// Refuses a frame at a pinned key that would push the working set over its limit, keeping the
    /// store unchanged.
    pub fn insert(&mut self, key: (String, i64), value: T) -> Result<u64, WorkingSetOverBudget> {
        self.insert_entry(key, value, None)
    }

    /// As [`Self::insert`], for a frame its source presents at `pts` ticks, which
    /// [`Self::kept_at`] then finds under any key.
    ///
    /// # Errors
    /// As [`Self::insert`].
    pub fn insert_presented(
        &mut self,
        key: (String, i64),
        value: T,
        pts: i64,
    ) -> Result<u64, WorkingSetOverBudget> {
        self.insert_entry(key, value, Some(pts))
    }

    fn insert_entry(
        &mut self,
        key: (String, i64),
        value: T,
        presented_at: Option<i64>,
    ) -> Result<u64, WorkingSetOverBudget> {
        if self.is_pinned(&key) {
            let others = self.pinned_generations(Some(&key), None);
            self.admit_pinned(&others, None, (self.size)(&value))?;
        }
        if !self.frames.contains_key(&key) && self.frames.len() >= MAX_VIDEO_FRAMES {
            self.evict_oldest_frame();
        }
        let entry = Entry::new(value, presented_at);
        let generation = entry.generation;
        self.retire_following(&key);
        if let Some(old) = self.frames.insert(key, entry) {
            self.retire(old);
        }
        self.enforce_video_budget(Some(generation));
        Ok(generation)
    }

    fn retire_following(&mut self, key: &(String, i64)) {
        if self.following.is_empty() {
            return;
        }
        if let Some(Followed::Frame { entry, .. }) = self.following.remove(key) {
            self.retire(entry);
        }
    }

    /// Stores the frame after the one at `key`, with both frames' presentation times, and
    /// returns its new generation; `None`, storing nothing, when `key` holds no frame. The frame
    /// is pinned with its key and dropped when the key's frame is replaced or dropped.
    ///
    /// # Errors
    /// Refuses a frame at a pinned key that would push the working set over its limit, keeping the
    /// store unchanged.
    pub fn insert_following(
        &mut self,
        key: (String, i64),
        value: T,
        times: FramePair,
    ) -> Result<Option<u64>, WorkingSetOverBudget> {
        if !self.frames.contains_key(&key) {
            return Ok(None);
        }
        if self.is_pinned(&key) {
            let others = self.pinned_generations(None, None);
            self.admit_pinned(&others, None, (self.size)(&value))?;
        }
        let entry = Entry::new(value, Some(times.at));
        let generation = entry.generation;
        self.follow(key, entry, times);
        self.enforce_video_budget(Some(generation));
        Ok(Some(generation))
    }

    /// Makes the frame after the one at `requested` the frame `existing` holds as `kept`, sharing
    /// its generation and bytes. Returns `false`, changing nothing, when either key holds no
    /// such frame.
    ///
    /// # Errors
    /// Refuses a frame at a pinned key that would push the working set over its limit, keeping the
    /// store unchanged.
    pub fn alias_following(
        &mut self,
        existing: (&(String, i64), KeptFrame),
        requested: (String, i64),
        times: FramePair,
    ) -> Result<bool, WorkingSetOverBudget> {
        let Some(entry) = self.kept(existing.0, existing.1).map(Entry::shared) else {
            return Ok(false);
        };
        if !self.frames.contains_key(&requested) {
            return Ok(false);
        }
        if self.is_pinned(&requested) {
            let others = self.pinned_generations(None, None);
            self.admit_pinned(
                &others,
                Some(entry.generation),
                (self.size)(entry.value.as_ref()),
            )?;
        }
        self.follow(requested, entry, times);
        Ok(true)
    }

    /// Records that no frame follows the one at `key`: it is its source's last, or the host
    /// cannot name the next. Returns `false`, changing nothing, when `key` holds no frame.
    pub fn set_last(&mut self, key: (String, i64)) -> bool {
        if !self.frames.contains_key(&key) {
            return false;
        }
        if let Some(Followed::Frame { entry, .. }) = self.following.insert(key, Followed::Last) {
            self.retire(entry);
        }
        true
    }

    /// Whether `key` holds the frame after its own, or the record that there is none; an image
    /// answering for `key` has none.
    #[must_use]
    pub fn follows(&self, source: &str, time: i64) -> bool {
        let key = (source.to_owned(), time);
        self.following.contains_key(&key)
            || (!self.frames.contains_key(&key) && self.images.contains_key(source))
    }

    /// A key of `source` that keeps the frame presented at `pts` ticks and which of its two frames
    /// that is. A frame stored without a presentation time ([`Self::insert`]) is found only by a
    /// key that holds the frame after it.
    #[must_use]
    pub fn kept_at(&self, source: &str, pts: i64) -> Option<((String, i64), KeptFrame)> {
        let presented = self
            .frames
            .iter()
            .find(|(key, entry)| entry.presented_at == Some(pts) && key.0 == source)
            .map(|(key, _)| (key.clone(), KeptFrame::Presented));
        if presented.is_some() {
            return presented;
        }
        self.following.iter().find_map(|(key, followed)| {
            let Followed::Frame {
                presented_at, at, ..
            } = followed
            else {
                return None;
            };
            let kept = if *presented_at == pts {
                KeptFrame::Presented
            } else if *at == pts {
                KeptFrame::Following
            } else {
                return None;
            };
            (key.0 == source).then(|| (key.clone(), kept))
        })
    }

    fn follow(&mut self, key: (String, i64), entry: Entry<T>, times: FramePair) {
        let generation = entry.generation;
        let old = self.following.insert(
            key,
            Followed::Frame {
                entry,
                presented_at: times.presented_at,
                at: times.at,
            },
        );
        if let Some(Followed::Frame { entry: old, .. }) = old
            && old.generation != generation
        {
            self.retire(old);
        }
    }

    fn kept(&self, key: &(String, i64), kept: KeptFrame) -> Option<&Entry<T>> {
        match kept {
            KeptFrame::Presented => self.frames.get(key),
            KeptFrame::Following => self.following.get(key)?.entry(),
        }
    }

    /// Makes `requested` answer with the frame `existing` holds as `kept`, as [`Self::alias`]
    /// does for a presented frame.
    ///
    /// # Errors
    /// As [`Self::alias`].
    pub fn alias_kept(
        &mut self,
        existing: (&(String, i64), KeptFrame),
        requested: (String, i64),
    ) -> Result<bool, WorkingSetOverBudget> {
        if existing.1 == KeptFrame::Presented {
            return self.alias(existing.0, requested);
        }
        let Some(entry) = self.kept(existing.0, existing.1).map(Entry::shared) else {
            return Ok(false);
        };
        self.share(entry, requested)
    }

    /// Makes `requested` answer with the frame at `existing`, sharing its generation and bytes.
    /// Returns `false` when `existing` holds no frame.
    ///
    /// # Errors
    /// Refuses an alias into a pinned key that would push the working set over its limit, keeping
    /// the store unchanged.
    pub fn alias(
        &mut self,
        existing: &(String, i64),
        requested: (String, i64),
    ) -> Result<bool, WorkingSetOverBudget> {
        let Some(entry) = self.frames.get(existing).map(Entry::shared) else {
            return Ok(false);
        };
        if existing == &requested {
            return Ok(true);
        }
        self.share(entry, requested)
    }

    fn share(
        &mut self,
        entry: Entry<T>,
        requested: (String, i64),
    ) -> Result<bool, WorkingSetOverBudget> {
        let generation = entry.generation;
        if self.is_pinned(&requested) {
            let others = self.pinned_generations(Some(&requested), None);
            self.admit_pinned(&others, Some(generation), (self.size)(entry.value.as_ref()))?;
        }
        if !self.frames.contains_key(&requested) && self.frames.len() >= MAX_VIDEO_FRAMES {
            self.evict_oldest_frame();
        }
        let replaced = !self.following.is_empty()
            && self
                .frames
                .get(&requested)
                .is_some_and(|old| old.generation != generation);
        if replaced {
            self.retire_following(&requested);
        }
        if let Some(old) = self.frames.insert(requested, entry)
            && old.generation != generation
        {
            self.retire(old);
        }
        Ok(true)
    }

    /// Stores `source`'s time-independent image and returns its new generation; the image
    /// answers every time with no exact frame.
    ///
    /// # Errors
    /// Refuses a pinned source's image that would push the working set over its limit, keeping the
    /// store unchanged.
    pub fn insert_image(&mut self, source: String, value: T) -> Result<u64, WorkingSetOverBudget> {
        if self.image_pinned(&source) {
            let others = self.pinned_generations(None, Some(&source));
            self.admit_pinned(&others, None, (self.size)(&value))?;
        }
        if !self.images.contains_key(&source) && self.images.len() >= MAX_IMAGES {
            self.evict_oldest_image();
        }
        let entry = Entry::new(value, None);
        let generation = entry.generation;
        if let Some(old) = self.images.insert(source, entry) {
            self.retire(old);
        }
        self.enforce_video_budget(Some(generation));
        Ok(generation)
    }

    /// Whether `source`'s image is still the upload `generation` names. The store evicts images
    /// on its own, so a host checks before relying on an earlier upload.
    #[must_use]
    pub fn holds_image(&self, source: &str, generation: u64) -> bool {
        self.images
            .get(source)
            .is_some_and(|entry| entry.generation == generation)
    }

    /// The frame stored at `source` and `time`, else the source's image.
    #[must_use]
    pub fn get(&self, source: &str, time: i64) -> Option<&T> {
        self.lookup(source, time).map(|entry| entry.value.as_ref())
    }

    /// The frame stored as the one after the frame at `source` and `time`.
    #[must_use]
    pub fn following_value(&self, source: &str, time: i64) -> Option<&T> {
        match self.following.get(&(source.to_owned(), time)) {
            Some(Followed::Frame { entry, .. }) => Some(entry.value.as_ref()),
            Some(Followed::Last) | None => None,
        }
    }

    /// Whether `accept` holds for any live frame, image or following frame; retired entries are
    /// not read.
    pub fn any_value(&self, accept: impl Fn(&T) -> bool) -> bool {
        self.values().any(accept)
    }

    /// Every live frame, image and following frame, aliases repeated; retired entries are left
    /// out.
    pub fn values(&self) -> impl Iterator<Item = &T> {
        self.frames
            .values()
            .chain(self.images.values())
            .chain(self.following.values().filter_map(Followed::entry))
            .map(|entry| entry.value.as_ref())
    }

    /// The upload generation `get` would answer from. A store never reuses generations.
    #[must_use]
    pub fn generation(&self, source: &str, time: i64) -> Option<u64> {
        self.lookup(source, time).map(|entry| entry.generation)
    }

    fn lookup(&self, source: &str, time: i64) -> Option<&Entry<T>> {
        self.frames
            .get(&(source.to_owned(), time))
            .or_else(|| self.images.get(source))
    }

    /// Drops the frame at `source` and `time`; returns whether there was one.
    pub fn remove(&mut self, source: &str, time: i64) -> bool {
        let key = (source.to_owned(), time);
        if !self.following.is_empty() {
            self.following.remove(&key);
        }
        self.frames.remove(&key).is_some()
    }

    /// Generations held, retired ones included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.generations().len()
    }

    /// Whether nothing is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Retired entries held for release.
    #[must_use]
    pub fn retired_len(&self) -> usize {
        self.retired.len()
    }

    /// Bytes every generation holds, measured by `bytes`, each counted once.
    pub fn retained_bytes(&self, bytes: impl Fn(&T) -> u64) -> u64 {
        let mut counted = HashSet::new();
        self.frames
            .values()
            .chain(self.images.values())
            .chain(self.retired.values())
            .chain(self.following.values().filter_map(Followed::entry))
            .filter(|entry| counted.insert(entry.generation))
            .fold(0_u64, |total, entry| {
                total.saturating_add(bytes(entry.value.as_ref()))
            })
    }

    /// Drops every frame, alias, image, and retired entry of `generation`. Returns whether
    /// anything was dropped.
    pub fn release_generation(&mut self, generation: u64) -> bool {
        let retired = self.retired.remove(&generation).is_some();
        let before_frames = self.frames.len();
        self.frames
            .retain(|_, entry| entry.generation != generation);
        let before_images = self.images.len();
        self.images
            .retain(|_, entry| entry.generation != generation);
        let before_following = self.following.len();
        if before_following != 0 {
            self.following.retain(|_, followed| {
                followed
                    .entry()
                    .is_none_or(|entry| entry.generation != generation)
            });
            self.drop_unpresented();
        }
        retired
            || before_frames != self.frames.len()
            || before_images != self.images.len()
            || before_following != self.following.len()
    }

    fn drop_unpresented(&mut self) {
        if !self.following.is_empty() {
            self.following
                .retain(|key, _| self.frames.contains_key(key));
        }
    }

    /// Drops everything.
    pub fn clear(&mut self) {
        self.frames.clear();
        self.following.clear();
        self.images.clear();
        self.retired.clear();
    }

    /// Invalidates derived values everywhere, including aliases and retirees.
    pub fn retain_values(&mut self, keep: impl Fn(&T) -> bool) {
        self.frames.retain(|_, entry| keep(&entry.value));
        self.images.retain(|_, entry| keep(&entry.value));
        self.retired.retain(|_, entry| keep(&entry.value));
        if !self.following.is_empty() {
            self.following
                .retain(|_, followed| followed.entry().is_none_or(|entry| keep(&entry.value)));
            self.drop_unpresented();
        }
    }

    /// Keeps only the frames and images `keep` accepts, given their source. Retired entries
    /// stay.
    pub fn retain_entries(&mut self, keep: impl Fn(&str, &T) -> bool) {
        self.frames
            .retain(|(source, _), entry| keep(source, &entry.value));
        self.images
            .retain(|source, entry| keep(source, &entry.value));
        if !self.following.is_empty() {
            self.following.retain(|(source, _), followed| {
                followed
                    .entry()
                    .is_none_or(|entry| keep(source, &entry.value))
            });
            self.drop_unpresented();
        }
    }

    /// Keeps only the frames and images of sources `keep` accepts. Retired entries stay until
    /// released or evicted.
    pub fn retain_sources(&mut self, keep: impl Fn(&str) -> bool) {
        self.frames.retain(|(source, _), _| keep(source));
        self.images.retain(|source, _| keep(source));
        self.drop_unpresented();
    }

    /// Drops one source's frames and image after its media changed. Retired entries stay until
    /// released.
    pub fn release_source(&mut self, source: &str) -> bool {
        let before = self.frames.len() + self.images.len();
        self.retain_sources(|kept| kept != source);
        before != self.frames.len() + self.images.len()
    }

    /// Drops `source`'s frames before `before`, a time on that source's own timeline.
    pub fn trim_before(&mut self, source: &str, before: i64) {
        self.frames
            .retain(|(kept, time), _| kept != source || *time >= before);
        self.drop_unpresented();
    }

    fn retire(&mut self, entry: Entry<T>) {
        while self.retired.len() >= MAX_RETIRED {
            let Some(oldest) = self.retired.keys().min().copied() else {
                break;
            };
            self.retired.remove(&oldest);
        }
        self.retired.insert(entry.generation, entry);
    }

    fn generations(&self) -> HashSet<u64> {
        self.frames
            .values()
            .chain(self.images.values())
            .chain(self.retired.values())
            .chain(self.following.values().filter_map(Followed::entry))
            .map(|entry| entry.generation)
            .collect()
    }

    fn evict_oldest_frame(&mut self) {
        let pinned = self.pinned_generations(None, None);
        let key = self
            .frames
            .iter()
            .filter(|(_, entry)| !pinned.contains(&entry.generation))
            .min_by_key(|(_, entry)| entry.generation)
            .map(|(key, _)| key.clone());
        if let Some(key) = key {
            if !self.following.is_empty() {
                self.following.remove(&key);
            }
            self.frames.remove(&key);
        }
    }

    fn evict_oldest_image(&mut self) {
        let pinned = self.pinned_generations(None, None);
        let key = self
            .images
            .iter()
            .filter(|(_, entry)| !pinned.contains(&entry.generation))
            .min_by_key(|(_, entry)| entry.generation)
            .map(|(key, _)| key.clone());
        if let Some(key) = key {
            self.images.remove(&key);
        }
    }
}

#[cfg(test)]
#[path = "frame_store_tests.rs"]
mod tests;
