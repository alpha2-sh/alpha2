use super::{
    FramePair, FrameStore, KeptFrame, MAX_IMAGES, MAX_RETIRED, MAX_VIDEO_FRAMES,
    WorkingSetOverBudget,
};

/// One `Rgba16Float` 4K upload.
const FRAME_4K: u64 = 3840 * 2160 * 8;

fn keys(source: &str, times: std::ops::Range<i64>) -> Vec<(String, i64)> {
    times.map(|time| (source.to_owned(), time)).collect()
}

#[test]
fn a_working_set_over_the_budget_is_refused_at_the_upload_that_outgrows_it() {
    // Seventeen 4K layers at 1 GiB: sixteen fit. Unpinned, the store would evict the first to
    // take the last and the export would refill it forever.
    let mut store = FrameStore::sized(|bytes: &u64| *bytes, 1 << 30);
    store.pin(keys("video", 0..17));
    for time in 0..16 {
        store
            .insert(("video".into(), time), FRAME_4K)
            .expect("sixteen fit");
    }
    assert_eq!(
        store.insert(("video".into(), 16), FRAME_4K),
        Err(WorkingSetOverBudget {
            held: 16 * FRAME_4K,
            requested: FRAME_4K,
            limit: 1 << 30,
            sources: 17,
        }),
    );
    assert_eq!(
        store
            .insert(("video".into(), 16), FRAME_4K)
            .unwrap_err()
            .needed(),
        17 * FRAME_4K
    );
    assert!((0..16).all(|time| store.get("video", time).is_some()));
    assert!(store.get("video", 16).is_none());
    // Replacing a pinned frame counts the frames beside it, not the one it replaces.
    store
        .insert(("video".into(), 3), FRAME_4K)
        .expect("a replacement fits where its frame was");
    // So does aliasing an unpinned frame into the working set.
    store
        .insert(("other".into(), 0), FRAME_4K)
        .expect("an unpinned frame is kept as the newest");
    assert_eq!(
        store.alias(&("other".into(), 0), ("video".into(), 16)),
        Err(WorkingSetOverBudget {
            held: 16 * FRAME_4K,
            requested: FRAME_4K,
            limit: 1 << 30,
            sources: 17,
        }),
    );
    assert!(store.get("video", 16).is_none());
    // An alias of a frame the working set already holds adds nothing.
    assert_eq!(
        store.alias(&("video".into(), 0), ("video".into(), 16)),
        Ok(true)
    );
    store.unpin();
    store
        .insert(("video".into(), 17), FRAME_4K)
        .expect("unpinned uploads are never refused");
    assert!(store.retained_bytes(|bytes| *bytes) <= 1 << 30);
}

#[test]
fn a_working_set_may_outgrow_the_budget_up_to_its_own_limit() {
    let mut store = FrameStore::sized(|bytes: &u64| *bytes, 2 * FRAME_4K);
    store.set_working_set_limit(4 * FRAME_4K);
    store.insert(("old".into(), 0), FRAME_4K).expect("fits");
    store.pin(keys("video", 0..5));
    for time in 0..4 {
        store
            .insert(("video".into(), time), FRAME_4K)
            .expect("inside the limit");
    }
    assert!((0..4).all(|time| store.get("video", time).is_some()));
    assert!(store.get("old", 0).is_none(), "the budget bounds the rest");
    assert_eq!(
        store.insert(("video".into(), 4), FRAME_4K),
        Err(WorkingSetOverBudget {
            held: 4 * FRAME_4K,
            requested: FRAME_4K,
            limit: 4 * FRAME_4K,
            sources: 5,
        }),
    );
    store.unpin();
    store.insert(("next".into(), 0), FRAME_4K).expect("fits");
    assert_eq!(store.retained_bytes(|bytes| *bytes), 2 * FRAME_4K);
}

#[test]
fn a_pinned_working_set_outgrows_the_count_limits() {
    let mut store = FrameStore::sized(|bytes: &u64| *bytes, u64::MAX);
    let photos = i64::try_from(MAX_IMAGES).expect("small") + 1;
    let frames = i64::try_from(MAX_VIDEO_FRAMES).expect("small") + 1;
    store.pin(
        (0..photos)
            .map(|photo| (format!("photo-{photo}"), 0))
            .chain(keys("video", 0..frames)),
    );
    for photo in 0..photos {
        store
            .insert_image(format!("photo-{photo}"), 1)
            .expect("admitted");
    }
    for time in 0..frames {
        store.insert(("video".into(), time), 1).expect("admitted");
    }
    assert!((0..photos).all(|photo| store.get(&format!("photo-{photo}"), 0).is_some()));
    assert!((0..frames).all(|time| store.get("video", time).is_some()));
}

#[test]
fn a_working_set_of_one_frame_is_kept_over_the_budget() {
    let mut store = FrameStore::sized(|bytes: &u64| *bytes, 64);
    store.pin(keys("video", 0..1));
    store
        .insert(("video".into(), 0), 128)
        .expect("one frame is never refused");
    assert!(store.get("video", 0).is_some());
    // Its image counts as the frame where no exact frame answers.
    store.pin([("still".to_owned(), 0), ("video".to_owned(), 0)]);
    assert!(store.insert_image("still".into(), 1).is_err());
}

#[test]
fn the_budget_evicts_around_the_pinned_working_set() {
    // Each frame's 4K upload evicts earlier frames, never the still the frame also shows.
    let mut store = FrameStore::sized(|bytes: &u64| *bytes, 256 << 20);
    let logo = store
        .insert_image("logo".into(), 8 << 20)
        .expect("admitted");
    for time in 0..8 {
        store.pin([("logo".to_owned(), time), ("video".to_owned(), time)]);
        store
            .insert(("video".into(), time), FRAME_4K)
            .expect("the frame's working set fits");
        assert!(store.holds_image("logo", logo), "the still at frame {time}");
        assert!(store.get("video", time).is_some());
        assert!(store.retained_bytes(|bytes| *bytes) <= 256 << 20);
    }
    for index in 0..MAX_IMAGES {
        store
            .insert_image(format!("photo-{index}"), 0)
            .expect("admitted");
    }
    assert!(store.holds_image("logo", logo));
    // An image a pinned key does not show (its exact frame answers) is not in the working set.
    store.pin([("video".to_owned(), 7)]);
    store
        .insert_image("video".into(), 1 << 30)
        .expect("not shown, so not refused");
}

#[test]
fn replacement_images_and_aliases_share_the_retained_byte_budget() {
    let mut store = FrameStore::sized(|bytes: &u64| *bytes, 64 << 20);
    for _ in 0..100 {
        store
            .insert(("video".into(), 0), 16 << 20)
            .expect("admitted");
        assert!(
            store
                .alias(&("video".into(), 0), ("video".into(), 1))
                .expect("admitted")
        );
        store
            .insert_image("image".into(), 16 << 20)
            .expect("admitted");
        assert!(store.retained_bytes(|bytes| *bytes) <= 64 << 20);
        assert!(store.get("video", 0).is_some());
        assert!(store.get("image", 0).is_some());
    }
    store.set_video_byte_budget(16 << 20);
    assert_eq!(store.retained_bytes(|bytes| *bytes), 16 << 20);
    store.set_video_byte_budget(0);
    assert_eq!(store.len(), 0);
}

#[test]
fn eviction_releases_cache_ownership_without_invalidating_an_owned_lease() {
    let mut store = FrameStore::sized(|_: &std::sync::Arc<()>| 1, 2);
    let lease = std::sync::Arc::new(());
    let weak = std::sync::Arc::downgrade(&lease);
    store
        .insert(("video".into(), 0), lease.clone())
        .expect("admitted");
    for _ in 0..10 {
        store
            .insert(("video".into(), 0), std::sync::Arc::new(()))
            .expect("admitted");
    }
    assert!(weak.upgrade().is_some());
    drop(lease);
    assert!(weak.upgrade().is_none());
}

#[test]
fn video_frames_stay_within_the_byte_budget_when_nothing_retires_them() {
    // Nothing retires these uploads, so the store alone bounds them: 16 MB frames against a
    // 64 MB budget leave the newest four.
    let mut store = FrameStore::sized(|bytes: &u64| *bytes, 64 << 20);
    for time in 0..100 {
        store
            .insert(("video".into(), time), 16 << 20)
            .expect("admitted");
    }
    assert!(store.video_bytes() <= 64 << 20);
    assert_eq!(store.video_bytes(), 64 << 20);
    for time in 96..100 {
        assert!(store.get("video", time).is_some(), "frame {time}");
    }
    assert!(store.get("video", 95).is_none());
    // A frame larger than the whole budget is still kept so it can be presented.
    store
        .insert(("video".into(), 100), 128 << 20)
        .expect("admitted");
    assert!(store.get("video", 100).is_some());
    assert_eq!(store.video_bytes(), 128 << 20);
    store.set_video_byte_budget(0);
    assert_eq!(store.video_bytes(), 0);
}

#[test]
fn retaining_sources_drops_only_the_others() {
    let mut store = FrameStore::default();
    store.insert(("kept".into(), 10), 1).expect("admitted");
    store
        .insert_image("kept-image".into(), 2)
        .expect("admitted");
    store.insert(("dropped".into(), 10), 3).expect("admitted");
    store
        .insert_image("dropped-image".into(), 4)
        .expect("admitted");
    store.retain_sources(|source| !source.starts_with("dropped"));
    assert_eq!(store.get("kept", 10), Some(&1));
    assert_eq!(store.get("kept-image", 0), Some(&2));
    assert_eq!(store.get("dropped", 10), None);
    assert_eq!(store.get("dropped-image", 0), None);
}

#[test]
fn an_image_the_store_dropped_on_its_own_is_no_longer_held() {
    let mut store = FrameStore::sized(|bytes: &u64| *bytes, 64);
    let logo = store.insert_image("logo".into(), 1).expect("admitted");
    assert!(store.holds_image("logo", logo));
    // The count limit drops the oldest image, which a host uploaded first and keeps showing.
    for index in 0..MAX_IMAGES {
        store
            .insert_image(format!("photo-{index}"), 0)
            .expect("admitted");
    }
    assert!(!store.holds_image("logo", logo));
    let logo = store.insert_image("logo".into(), 1).expect("admitted");
    assert!(store.holds_image("logo", logo));
    store.insert(("video".into(), 0), 64).expect("admitted");
    assert!(!store.holds_image("logo", logo));
    let first = store.insert_image("still".into(), 1).expect("admitted");
    let second = store.insert_image("still".into(), 1).expect("admitted");
    assert!(!store.holds_image("still", first));
    assert!(store.holds_image("still", second));
    assert!(!store.holds_image("missing", second));
}

#[test]
fn releasing_a_source_drops_its_frames_and_image_only() {
    let mut store = FrameStore::default();
    store.insert(("changed".into(), 0), 1).expect("admitted");
    store
        .alias(&("changed".into(), 0), ("changed".into(), 1))
        .expect("admitted");
    store.insert_image("changed".into(), 2).expect("admitted");
    store.insert(("kept".into(), 0), 3).expect("admitted");
    assert!(store.release_source("changed"));
    assert!(!store.release_source("changed"));
    assert_eq!(store.get("changed", 0), None);
    assert_eq!(store.get("changed", 1), None);
    assert_eq!(store.get("kept", 0), Some(&3));
}

#[test]
fn invalidating_derived_values_covers_retired_generations_and_aliases() {
    let mut store = FrameStore::default();
    store.insert_image("raw".into(), false).expect("admitted");
    store.insert(("video".into(), 0), true).expect("admitted");
    store
        .alias(&("video".into(), 0), ("video".into(), 1))
        .expect("admitted");
    store.insert(("video".into(), 0), true).expect("admitted");
    store.retain_values(|derived| !derived);
    assert_eq!(store.len(), 1);
    assert_eq!(store.retired_len(), 0);
    assert_eq!(store.get("raw", 0), Some(&false));
    assert_eq!(store.get("video", 0), None);
    assert_eq!(store.get("video", 1), None);
}

#[test]
fn video_lookup_remains_exact_but_images_cover_every_timestamp() {
    let mut store = FrameStore::default();
    store.insert(("video".into(), 42), 1).expect("admitted");
    let image = store.insert_image("image".into(), 2).expect("admitted");
    assert_eq!(store.get("video", 42), Some(&1));
    assert_eq!(store.get("video", 43), None);
    for time in [0, 1, 959_999, 960_000, i64::MAX] {
        assert_eq!(store.get("image", time), Some(&2));
    }
    assert!(store.release_generation(image));
    assert_eq!(store.get("image", 0), None);
}

#[test]
fn replacing_an_image_or_frame_does_not_release_the_new_generation() {
    let mut store = FrameStore::default();
    let old_image = store.insert_image("image".into(), 1).expect("admitted");
    let new_image = store.insert_image("image".into(), 2).expect("admitted");
    let old_video = store.insert(("video".into(), 10), 3).expect("admitted");
    let new_video = store.insert(("video".into(), 10), 4).expect("admitted");
    assert_eq!(store.len(), 4);
    assert!(store.release_generation(old_image));
    assert!(store.release_generation(old_video));
    assert!(!store.release_generation(old_video));
    assert_eq!(store.get("image", 1), Some(&2));
    assert_eq!(store.get("video", 10), Some(&4));
    assert!(store.release_generation(new_image));
    assert!(store.release_generation(new_video));
    assert_eq!(store.len(), 0);
}

#[test]
fn exact_requests_can_alias_one_physical_generation() {
    let mut store = FrameStore::default();
    let generation = store.insert(("video".into(), 10), 7_u64).expect("admitted");
    assert!(
        store
            .alias(&("video".into(), 10), ("video".into(), 11))
            .expect("admitted")
    );
    assert!(
        store
            .alias(&("video".into(), 11), ("video".into(), 10))
            .expect("admitted")
    );
    assert_eq!(store.get("video", 10), Some(&7));
    assert_eq!(store.get("video", 11), Some(&7));
    assert_eq!(store.len(), 1);
    assert_eq!(store.retired_len(), 0);
    assert_eq!(store.retained_bytes(|value| *value), 7);
    assert!(store.release_generation(generation));
    assert_eq!(store.get("video", 10), None);
    assert_eq!(store.get("video", 11), None);
    assert_eq!(store.len(), 0);
}

#[test]
fn aliasing_requires_a_live_exact_source_key() {
    let mut store = FrameStore::default();
    assert!(
        !store
            .alias(&("video".into(), 10), ("video".into(), 11))
            .expect("admitted")
    );
    let generation = store.insert(("video".into(), 10), 7_u64).expect("admitted");
    assert!(store.remove("video", 10));
    assert_eq!(store.get("video", 10), None);
    let generation = store
        .insert(("video".into(), 10), generation)
        .expect("admitted");
    assert!(store.release_generation(generation));
    assert!(
        !store
            .alias(&("video".into(), 10), ("video".into(), 11))
            .expect("admitted")
    );
}

#[test]
fn retained_generations_and_live_frames_are_bounded() {
    let mut store = FrameStore::default();
    for generation in 0..(MAX_RETIRED + 10) {
        store
            .insert(("same".into(), 1), generation)
            .expect("admitted");
    }
    assert_eq!(store.retired_len(), MAX_RETIRED);

    for time in 0..(MAX_VIDEO_FRAMES + 10) {
        store
            .insert(("video".into(), i64::try_from(time).expect("time")), time)
            .expect("admitted");
    }
    assert!(store.frames.len() <= MAX_VIDEO_FRAMES);
    store.insert(("other".into(), 0), 0).expect("admitted");
    store.trim_before("video", i64::try_from(MAX_VIDEO_FRAMES).expect("time"));
    assert!(store.frames.keys().all(|(source, time)| {
        source != "video" || *time >= i64::try_from(MAX_VIDEO_FRAMES).expect("time")
    }));
    assert!(store.frames.contains_key(&("other".into(), 0)));
    store.clear();
    assert_eq!(store.len(), 0);
}

#[test]
fn retained_bytes_include_live_images_frames_and_replaced_entries() {
    let mut store = FrameStore::default();
    store.insert(("video".into(), 1), 10_u64).expect("admitted");
    store.insert(("video".into(), 1), 20_u64).expect("admitted");
    store
        .insert_image("image".into(), 30_u64)
        .expect("admitted");
    assert_eq!(store.retained_bytes(|value| *value), 60);
}

#[test]
fn unpinning_remembers_what_the_working_set_held() {
    let mut store = FrameStore::sized(|bytes: &u64| *bytes, 1 << 30);
    store.pin(keys("video", 0..4));
    for time in 0..4 {
        store
            .insert(("video".into(), time), FRAME_4K)
            .expect("fits");
    }
    store.insert(("unused".into(), 0), FRAME_4K).expect("fits");
    assert_eq!(store.last_working_set_bytes(), 0);
    store.unpin();
    assert_eq!(store.last_working_set_bytes(), 4 * FRAME_4K);
    // A host that lowers the budget to below that working set keeps it: the next frame of the
    // same four layers still fits once the unpinned frames are evicted.
    store.set_video_byte_budget((64 << 20).max(store.last_working_set_bytes()));
    store.pin(keys("video", 4..8));
    for time in 4..8 {
        store
            .insert(("video".into(), time), FRAME_4K)
            .expect("the next frame fits");
    }
}

#[test]
fn a_held_frame_outlives_the_frames_drawn_before_it() {
    let mut store = FrameStore::sized(|bytes: &u64| *bytes, FRAME_4K);
    store.set_working_set_limit(6 * FRAME_4K);
    let kept = |store: &FrameStore<u64>, times: std::ops::Range<i64>| {
        times
            .filter(|time| store.get("video", *time).is_some())
            .count()
    };
    let fill = |store: &mut FrameStore<u64>, times: std::ops::Range<i64>| {
        for time in times {
            store
                .insert(("video".into(), time), FRAME_4K)
                .expect("inside the limit");
        }
    };
    store.hold(0, keys("video", 0..4));
    fill(&mut store, 0..2);
    store.unpin_drawn(1);
    fill(&mut store, 2..4);
    assert_eq!(kept(&store, 0..4), 4, "past a whole frame");
    store.pin(keys("video", 10..13));
    fill(&mut store, 10..12);
    assert_eq!(kept(&store, 0..12), 6, "beside an incomplete one");
    assert_eq!(
        store.insert(("video".into(), 12), FRAME_4K),
        Err(WorkingSetOverBudget {
            held: 6 * FRAME_4K,
            requested: FRAME_4K,
            limit: 6 * FRAME_4K,
            sources: 7,
        }),
    );
    store.unpin_drawn(1);
    assert_eq!(store.last_working_set_bytes(), 2 * FRAME_4K);
    fill(&mut store, 20..21);
    assert_eq!(kept(&store, 0..13), 4, "only the held frame is pinned");
    store.unpin_drawn(0);
    assert_eq!(store.last_working_set_bytes(), 4 * FRAME_4K);
    fill(&mut store, 21..22);
    assert_eq!(store.retained_bytes(|bytes| *bytes), FRAME_4K, "drawn");
}

#[test]
fn a_held_frame_gives_way_to_the_next_held_one_and_to_a_full_release() {
    for release in [
        |store: &mut FrameStore<u64>| store.hold(1, keys("video", 4..5)),
        FrameStore::unpin,
    ] {
        let mut store = FrameStore::sized(|bytes: &u64| *bytes, FRAME_4K);
        store.set_working_set_limit(4 * FRAME_4K);
        store.hold(0, keys("video", 0..2));
        for time in 0..2 {
            store
                .insert(("video".into(), time), FRAME_4K)
                .expect("inside the limit");
        }
        release(&mut store);
        store
            .insert(("video".into(), 4), FRAME_4K)
            .expect("the newest frame");
        assert_eq!(store.retained_bytes(|bytes| *bytes), FRAME_4K);
    }
}

const PAIR: FramePair = FramePair {
    presented_at: 0,
    at: 4_000,
};

#[test]
fn a_key_answers_for_the_frame_after_its_own_once_the_host_stored_it() {
    use crate::{Following, FrameProvider};
    use alpha2_media::SourceId;
    use alpha2_render::{CpuImage, CpuSource, RenderSize};
    use alpha2_time::MediaTime;

    let picture = || {
        CpuSource::image(std::sync::Arc::new(
            CpuImage::from_premultiplied_rgba8(RenderSize::new(1, 1).expect("size"), &[0; 4])
                .expect("picture"),
        ))
    };
    let video = SourceId::new("video").expect("id");
    let still = SourceId::new("still").expect("id");
    let mut store = FrameStore::<CpuSource>::default();
    assert_eq!(
        store.insert_following(("video".into(), 1_000), picture(), PAIR),
        Ok(None)
    );
    store
        .insert(("video".into(), 1_000), picture())
        .expect("stored");
    assert!(matches!(
        store.following_for(&video, MediaTime(1_000)),
        Following::Pending
    ));
    let generation = store
        .insert_following(("video".into(), 1_000), picture(), PAIR)
        .expect("fits")
        .expect("its key holds a frame");
    let Following::Frame(following) = store.following_for(&video, MediaTime(1_000)) else {
        panic!("the frame after is stored");
    };
    assert_eq!(
        (following.presented_at, following.at),
        (MediaTime(0), MediaTime(4_000))
    );
    assert_ne!(following.key, store.source_key(&video, MediaTime(1_000)));
    assert!(store.release_generation(generation));
    assert!(matches!(
        store.following_for(&video, MediaTime(1_000)),
        Following::Pending
    ));
    assert!(store.set_last(("video".into(), 1_000)));
    assert!(matches!(
        store.following_for(&video, MediaTime(1_000)),
        Following::Last
    ));
    assert!(!store.set_last(("video".into(), 2_000)));

    store
        .insert_image("still".into(), picture())
        .expect("stored");
    assert!(matches!(
        store.following_for(&still, MediaTime(1_000)),
        Following::Last
    ));
}

#[test]
fn the_frame_after_a_key_is_pinned_and_dropped_with_it() {
    let mut store = FrameStore::sized(|bytes: &u64| *bytes, 3 * FRAME_4K);
    store.pin(keys("video", 0..1));
    store.insert(("video".into(), 0), FRAME_4K).expect("fits");
    store
        .insert_following(("video".into(), 0), FRAME_4K, PAIR)
        .expect("fits");
    for time in 1..4 {
        store
            .insert(("other".into(), time), FRAME_4K)
            .expect("fits");
    }
    assert!(store.follows("video", 0));
    assert!(store.get("video", 0).is_some());
    assert_eq!(store.retained_bytes(|bytes| *bytes), 3 * FRAME_4K);

    store.pin(keys("video", 0..2));
    store.insert(("video".into(), 1), FRAME_4K).expect("fits");
    assert_eq!(
        store.insert_following(("video".into(), 1), FRAME_4K, PAIR),
        Err(WorkingSetOverBudget {
            held: 3 * FRAME_4K,
            requested: FRAME_4K,
            limit: 3 * FRAME_4K,
            sources: 4,
        })
    );
    assert!(!store.follows("video", 1));
    store.unpin();

    assert!(store.remove("video", 0));
    assert!(!store.follows("video", 0));
}

#[test]
fn one_upload_serves_as_the_frame_after_one_key_and_the_frame_of_another() {
    let mut store = FrameStore::sized(|bytes: &u64| *bytes, u64::MAX);
    let key = |time: i64| ("video".to_owned(), time);
    store.insert(key(1_000), FRAME_4K).expect("fits");
    let after = store
        .insert_following(key(1_000), FRAME_4K, PAIR)
        .expect("fits")
        .expect("stored");
    assert_eq!(
        store.kept_at("video", PAIR.presented_at),
        Some((key(1_000), KeptFrame::Presented))
    );
    assert_eq!(
        store.kept_at("video", PAIR.at),
        Some((key(1_000), KeptFrame::Following))
    );
    assert_eq!(store.kept_at("video", 2_000), None);
    assert_eq!(store.kept_at("other", PAIR.at), None);
    assert_eq!(
        store.alias_kept((&key(1_000), KeptFrame::Following), key(4_000)),
        Ok(true)
    );
    assert_eq!(store.generation("video", 4_000), Some(after));

    store.insert(key(2_000), FRAME_4K).expect("fits");
    assert_eq!(
        store.alias_following((&key(4_000), KeptFrame::Presented), key(2_000), PAIR),
        Ok(true)
    );
    store.insert(key(3_000), FRAME_4K).expect("fits");
    assert_eq!(
        store.alias_following((&key(1_000), KeptFrame::Following), key(3_000), PAIR),
        Ok(true)
    );
    assert!(store.follows("video", 2_000) && store.follows("video", 3_000));
    assert_eq!(store.retained_bytes(|bytes| *bytes), 4 * FRAME_4K);
    assert_eq!(
        store.alias_following((&key(9_000), KeptFrame::Presented), key(2_000), PAIR),
        Ok(false)
    );
    assert_eq!(
        store.alias_following((&key(4_000), KeptFrame::Presented), key(9_000), PAIR),
        Ok(false)
    );

    let replaced = store.retired_len();
    store.insert(key(1_000), FRAME_4K).expect("fits");
    assert!(!store.follows("video", 1_000));
    assert_eq!(store.retired_len(), replaced + 2);

    assert!(store.release_generation(after));
    assert!(store.get("video", 4_000).is_none());
    assert!(!store.follows("video", 2_000) && !store.follows("video", 3_000));
    assert!(store.get("video", 2_000).is_some());
}

#[test]
fn the_following_value_is_the_frame_stored_after_a_key() {
    let mut store = FrameStore::default();
    store.insert(("video".into(), 0), 1_u64).expect("admitted");
    assert_eq!(store.following_value("video", 0), None);
    store
        .insert_following(("video".into(), 0), 2, PAIR)
        .expect("fits")
        .expect("its key holds a frame");
    assert_eq!(store.following_value("video", 0), Some(&2));
    assert_eq!(store.following_value("video", 1), None);
    assert!(store.set_last(("video".into(), 0)));
    assert_eq!(store.following_value("video", 0), None);
}

#[test]
fn any_value_reads_live_frames_images_and_following_frames_but_not_retired_ones() {
    let mut store = FrameStore::default();
    store.insert(("video".into(), 0), 1_u64).expect("admitted");
    store.insert(("video".into(), 0), 2).expect("admitted");
    assert_eq!(store.retired_len(), 1);
    assert!(!store.any_value(|value| *value == 1));
    assert!(store.any_value(|value| *value == 2));
    store.insert_image("image".into(), 3).expect("admitted");
    assert!(store.any_value(|value| *value == 3));
    store
        .insert_following(("video".into(), 0), 4, PAIR)
        .expect("fits")
        .expect("its key holds a frame");
    assert!(store.any_value(|value| *value == 4));
    assert!(!store.any_value(|value| *value == 5));
}

#[test]
fn a_working_set_with_a_limit_of_its_own_goes_over_the_budget_after_everything_else_left() {
    let mut store = FrameStore::sized(|bytes: &u64| *bytes, 100);
    store.set_working_set_limit(300);
    for time in 0..3 {
        store
            .insert(("kept".into(), time), 30)
            .expect("unpinned frames fit");
    }
    store.pin(keys("video", 0..4));
    for time in 0..3 {
        store
            .insert(("video".into(), time), 90)
            .expect("within the working set's limit");
        assert!((0..=time).all(|time| store.get("video", time).is_some()));
    }
    assert!((0..3).all(|time| store.get("kept", time).is_none()));
    assert_eq!(
        store.insert(("video".into(), 3), 90),
        Err(WorkingSetOverBudget {
            held: 270,
            requested: 90,
            limit: 300,
            sources: 4,
        })
    );
    store.unpin();
    store.set_video_byte_budget(100);
    assert_eq!(store.retained_bytes(|bytes| *bytes), 90);
}

#[test]
fn a_frame_is_found_by_its_presentation_time_under_any_key_of_its_source() {
    let mut store = FrameStore::default();
    let key = |source: &str, time: i64| (source.to_owned(), time);
    store
        .insert_presented(key("video", 10), "ten", 8)
        .expect("fits");
    store.insert(key("video", 20), "untimed").expect("fits");
    assert_eq!(
        store.kept_at("video", 8),
        Some((key("video", 10), KeptFrame::Presented))
    );
    assert_eq!(store.kept_at("video", 20), None);
    assert_eq!(store.kept_at("other", 8), None);
    store
        .alias(&key("video", 10), key("video", 11))
        .expect("fits");
    store.remove("video", 10);
    assert_eq!(
        store.kept_at("video", 8),
        Some((key("video", 11), KeptFrame::Presented)),
        "an alias keeps the time"
    );
}

#[test]
fn the_budget_takes_the_last_working_set_after_newer_frames() {
    let mut store = FrameStore::sized(|bytes: &u64| *bytes, 100);
    store
        .insert_presented(("held".into(), 0), 40, 0)
        .expect("fits");
    store.insert(("passed".into(), 0), 40).expect("fits");
    store.pin([("held".into(), 1)]);
    let (existing, kept) = store.kept_at("held", 0).expect("held");
    store
        .alias_kept((&existing, kept), ("held".into(), 1))
        .expect("fits");
    store.unpin();
    store.set_video_byte_budget(40);
    assert!(store.get("held", 1).is_some());
    assert!(store.get("passed", 0).is_none());
}

#[test]
fn an_image_answers_that_nothing_follows_it() {
    let mut store = FrameStore::default();
    store.insert_image("photo".into(), "photo").expect("fits");
    assert!(store.follows("photo", 5));
    store.insert(("photo".into(), 5), "frame").expect("fits");
    assert!(!store.follows("photo", 5));
}

#[test]
fn two_stores_never_give_the_same_key() {
    use crate::FrameProvider as _;
    use alpha2_media::SourceId;
    use alpha2_render::{CpuImage, CpuSource, RenderSize};
    use alpha2_time::MediaTime;

    let source = SourceId::new("video").expect("id");
    let key = |shade: u8| {
        let mut store = FrameStore::<CpuSource>::default();
        let picture = CpuImage::from_premultiplied_rgba8(
            RenderSize::new(1, 1).expect("size"),
            &[shade, shade, shade, 255],
        );
        let picture = CpuSource::image(std::sync::Arc::new(picture.expect("picture")));
        store.insert(("video".into(), 0), picture).expect("stored");
        store.source_key(&source, MediaTime::ZERO).expect("a key")
    };
    assert_ne!(key(0), key(255));
}
