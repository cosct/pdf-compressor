//! Target-size search state — per-image caches, probe rounds, and zero-reencode
//! final materialization of winning parameters.
//! 目标大小搜索状态 — 逐图缓存、探测轮次与获胜参数的零重编码最终物化。

use std::collections::{HashMap, HashSet};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};

use lopdf::{Document, Object, ObjectId, Stream};

use super::compressor::{
    apply_image_optimization, record_image_skip, take_image_tasks, CompressionStats, ImageTask,
};
use super::encode::{
    optimize_image_stream, pixel_count, ImageOptimization, ImageSearchCache, SkipPolicy,
};
use super::settings::CompressionSettings;
use crate::error::AppError;

/// Combined memory ceiling for target-size search: retained decoded bitmap
/// caches + active worker transient decode/resize/encode working memory.
/// Keeping both under one linked ceiling stops cache and workers from stacking
/// into multi-gigabyte RSS spikes.
pub(crate) const TARGET_SEARCH_TOTAL_MEMORY_BUDGET_BYTES: u64 = if cfg!(target_os = "android") {
    96 * 1024 * 1024
} else {
    768 * 1024 * 1024
};

/// Upper bound on retained decoded bitmaps across all images during target-size
/// search (at most half the combined ceiling so workers keep meaningful
/// parallelism even on large scanned documents).
pub(crate) const BITMAP_CACHE_MAX_BUDGET_BYTES: u64 = if cfg!(target_os = "android") {
    48 * 1024 * 1024
} else {
    384 * 1024 * 1024
};

/// One image object tracked across probe rounds: the moved-out original
/// streams plus the caches and the latest completed encoding.
pub(crate) struct ImageSearchEntry {
    pub object_id: ObjectId,
    pub stream: Stream,
    /// `(original object id, stream)` of the `/SMask`, cloned when the mask
    /// is shared by several images.
    pub smask: Option<(ObjectId, Stream)>,
    /// Resolved color-space context (ICC/Indexed/aliases) carried over from
    /// the preparation pass.
    pub color_space: Option<super::colorspace::ImageColorSpaceInfo>,
    /// `/JBIG2Globals` segment bytes carried over from the preparation pass.
    pub jbig2_globals: Option<Arc<Vec<u8>>>,
    pub cache: ImageSearchCache,
    last: Option<LastEncoding>,
    /// Per-entry ceiling (defaults to the global cache budget; overridable in
    /// unit tests to force immediate eviction on small fixtures).
    cache_budget: u64,
}

impl ImageSearchEntry {
    /// Move the stored optimization out if it matches `params`.
    pub(crate) fn take_last_optimization(
        &mut self,
        params: RoundParams,
    ) -> Option<ImageOptimization> {
        if self.last.as_ref().is_some_and(|last| last.params == params) {
            self.last.take().map(|last| last.optimization)
        } else {
            None
        }
    }
}

struct LastEncoding {
    params: RoundParams,
    optimization: ImageOptimization,
}

/// Probe parameters for one target-size search round.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct RoundParams {
    pub quality: u8,
    pub edge: u16,
}

/// Owned, `Arc`-shareable per-run context for probing across a persistent
/// worker pool. Tracks global retained cache bytes atomically so workers evict
/// once the shared cache budget fills up rather than dividing by image count.
pub(crate) struct SearchRuntime {
    pub settings: CompressionSettings,
    pub skip_policy: SkipPolicy,
    pub cancel_flag: Arc<AtomicBool>,
    pub task_id: String,
    pub cache_budget_bytes: u64,
    pub retained_cache_bytes: Arc<AtomicU64>,
}

/// Estimate how much bitmap cache budget `entries` can actually use, capped at
/// [`BITMAP_CACHE_MAX_BUDGET_BYTES`]. Small documents reserve less cache so
/// more of [`TARGET_SEARCH_TOTAL_MEMORY_BUDGET_BYTES`] remains available for
/// worker concurrency.
pub(crate) fn compute_cache_budget_bytes(entries: &[ImageSearchEntry]) -> u64 {
    let estimated_planes: u64 = entries
        .iter()
        .map(|entry| {
            pixel_count(&entry.stream)
                .map(|pixels| pixels.saturating_mul(3))
                .unwrap_or_else(|| (entry.stream.content.len() as u64).saturating_mul(6))
        })
        .fold(0u64, u64::saturating_add);
    estimated_planes.min(BITMAP_CACHE_MAX_BUDGET_BYTES)
}

/// Move the image objects (and their exclusive soft masks) out of the
/// document as search entries, largest first. Mirrors `take_image_tasks`.
pub(crate) fn take_image_search_entries(
    document: &mut Document,
    image_object_ids: &[ObjectId],
    shared_smask_ids: &HashSet<ObjectId>,
    color_spaces: &HashMap<ObjectId, super::colorspace::ImageColorSpaceInfo>,
    jbig2_globals: &HashMap<ObjectId, Arc<Vec<u8>>>,
) -> Vec<ImageSearchEntry> {
    take_image_tasks(
        document,
        image_object_ids,
        shared_smask_ids,
        color_spaces,
        jbig2_globals,
    )
    .into_iter()
    .map(|task: ImageTask| ImageSearchEntry {
        object_id: task.object_id,
        stream: task.stream,
        smask: task.smask,
        color_space: task.color_space,
        jbig2_globals: task.jbig2_globals,
        cache: ImageSearchCache::default(),
        last: None,
        cache_budget: BITMAP_CACHE_MAX_BUDGET_BYTES,
    })
    .collect()
}

/// Run one probe round for a single image at `params`; fills the caches and
/// stores the resulting optimization for later verification or final commit.
/// Returns the image's byte contribution to the output: re-encoded color +
/// alpha bytes, or the untouched stream bytes when skipped.
pub(crate) fn probe_image_at(
    entry: &mut ImageSearchEntry,
    params: RoundParams,
    runtime: &SearchRuntime,
    resizer: &mut fast_image_resize::Resizer,
) -> Result<usize, AppError> {
    let before_cached = entry.cache.cached_bytes();
    let round_settings = CompressionSettings {
        image_quality: params.quality,
        max_image_size_px: params.edge,
        ..runtime.settings.clone()
    };
    let optimization = optimize_image_stream(
        &entry.stream,
        entry.smask.as_ref().map(|(_, smask)| smask),
        &round_settings,
        &runtime.cancel_flag,
        &runtime.task_id,
        runtime.skip_policy,
        Some(&mut entry.cache),
        entry.color_space.as_ref(),
        entry.jbig2_globals.as_deref().map(Vec::as_slice),
        resizer,
    )?;

    // Trim against both the per-entry cap and the global retained-cache budget
    // BEFORE returning from the worker, so queued entries cannot accumulate
    // unbounded decoded planes. Entries are dispatched largest-first, so large
    // images claim the global cache budget ahead of tiny icons.
    let per_entry_limit = entry.cache_budget.min(runtime.cache_budget_bytes);
    if entry.cache.cached_bytes() > per_entry_limit {
        entry.cache.drop_bitmap();
    }
    if entry.cache.cached_bytes() > per_entry_limit {
        entry.cache.drop_products();
    }

    let mut after_cached = entry.cache.cached_bytes();
    if after_cached > before_cached {
        let growth = after_cached - before_cached;
        let current_total = runtime.retained_cache_bytes.load(Ordering::Relaxed);
        if current_total.saturating_add(growth) > runtime.cache_budget_bytes {
            entry.cache.drop_bitmap();
            after_cached = entry.cache.cached_bytes();
            if after_cached > before_cached
                && current_total.saturating_add(after_cached - before_cached)
                    > runtime.cache_budget_bytes
            {
                entry.cache.drop_products();
                after_cached = entry.cache.cached_bytes();
            }
        }
    }
    if after_cached >= before_cached {
        runtime
            .retained_cache_bytes
            .fetch_add(after_cached - before_cached, Ordering::Relaxed);
    } else {
        let freed = before_cached - after_cached;
        let mut current = runtime.retained_cache_bytes.load(Ordering::Relaxed);
        while let Err(actual) = runtime.retained_cache_bytes.compare_exchange_weak(
            current,
            current.saturating_sub(freed),
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            current = actual;
        }
    }

    let contribution = image_contribution(entry, &optimization);
    entry.last = Some(LastEncoding {
        params,
        optimization,
    });
    Ok(contribution)
}

/// Bytes this image adds to the serialized output for `optimization`.
/// Object framing (dictionaries, xref entries) is constant per image and
/// absorbed by the caller's baseline constant.
fn image_contribution(entry: &ImageSearchEntry, optimization: &ImageOptimization) -> usize {
    match optimization {
        ImageOptimization::Recompressed { stream, smask } => {
            stream.content.len() + smask.as_ref().map_or(0, |mask| mask.content.len())
        }
        ImageOptimization::Skipped { .. } => {
            entry.stream.content.len()
                + entry
                    .smask
                    .as_ref()
                    .map_or(0, |(_, mask)| mask.content.len())
        }
    }
}

/// Apply a saved round's `optimizations` into `document` for an intermediate
/// `save_modern` verification pass while keeping `entries` and `optimizations`
/// intact so the search can continue if this round is over budget or superseded.
pub(crate) fn apply_optimizations_for_verification(
    document: &mut Document,
    entries: &[ImageSearchEntry],
    optimizations: &HashMap<ObjectId, ImageOptimization>,
    stats: &mut CompressionStats,
) {
    for entry in entries {
        let Some(optimization) = optimizations.get(&entry.object_id) else {
            continue;
        };
        match optimization {
            ImageOptimization::Recompressed { stream, smask } => {
                let mut rebuilt = stream.clone();
                if rebuilt.dict.get(b"Filter").is_ok_and(|filter| {
                    matches!(filter, Object::Name(name) if name.as_slice() == b"CCITTFaxDecode")
                }) {
                    stats.images_bilevel_encoded += 1;
                }
                if let Some(smask_stream) = smask {
                    let smask_id = document.add_object(smask_stream.clone());
                    rebuilt.dict.set("SMask", Object::Reference(smask_id));
                }
                document
                    .objects
                    .insert(entry.object_id, Object::Stream(rebuilt));
                stats.images_recompressed += 1;
            }
            ImageOptimization::Skipped { reason } => {
                document
                    .objects
                    .insert(entry.object_id, Object::Stream(entry.stream.clone()));
                if let Some((smask_id, smask_stream)) = &entry.smask {
                    document
                        .objects
                        .insert(*smask_id, Object::Stream(smask_stream.clone()));
                }
                record_image_skip(stats, entry.object_id, reason.clone());
            }
        }
    }
}

/// Final zero-reencode, zero-clone commit: drops all retained bitmap caches
/// first (reclaiming hundreds of MiB before serialization), then moves the
/// winning compressed streams (or untouched originals on skip) straight into
/// `document.objects` by value.
pub(crate) fn commit_winning_optimizations(
    document: &mut Document,
    mut entries: Vec<ImageSearchEntry>,
    mut optimizations: HashMap<ObjectId, ImageOptimization>,
    stats: &mut CompressionStats,
) {
    // Release decoded planes before mutating/serializing the document so peak
    // RSS drops before `save_modern` runs.
    for entry in &mut entries {
        entry.cache.drop_bitmap();
        entry.cache.drop_products();
        entry.last = None;
    }

    // Deterministic object-id order ensures identical SMask object IDs and
    // skip notice ordering across parallel runs.
    entries.sort_unstable_by_key(|entry| entry.object_id);

    for entry in entries {
        let optimization =
            optimizations
                .remove(&entry.object_id)
                .unwrap_or_else(|| ImageOptimization::Skipped {
                    reason: "missing cached optimization; original image restored".into(),
                });
        apply_image_optimization(
            document,
            entry.object_id,
            entry.stream,
            entry.smask,
            optimization,
            stats,
        );
    }
}

/// Keep the search's cached bytes under `budget_bytes` and resync
/// `retained_tracker`. In Stage 1, **smallest** color planes are evicted first
/// so large, expensive-to-decode images stay cached across rounds in
/// heterogeneous documents; in Stage 2, alpha/G4 products are evicted if
/// products alone still exceed the budget.
pub(crate) fn enforce_bitmap_cache_budget(
    entries: &mut [ImageSearchEntry],
    budget_bytes: u64,
    retained_tracker: &AtomicU64,
) {
    let mut total: u64 = entries.iter().map(|entry| entry.cache.cached_bytes()).sum();
    if total <= budget_bytes {
        retained_tracker.store(total, Ordering::Relaxed);
        return;
    }

    // Stage 1: evict smallest color planes first so large, costly-to-decode
    // images retain their cached bitmaps in heterogeneous documents.
    let mut sized: Vec<(usize, u64)> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            entry
                .cache
                .cached_bitmap_bytes()
                .map(|bytes| (index, bytes))
        })
        .collect();
    sized.sort_unstable_by_key(|&(_, size)| size);
    for (index, size) in sized {
        if total <= budget_bytes {
            break;
        }
        total = total.saturating_sub(size);
        entries[index].cache.drop_bitmap();
    }
    if total <= budget_bytes {
        retained_tracker.store(total, Ordering::Relaxed);
        return;
    }

    // Stage 2: alpha and G4 products, largest contributor first.
    let mut product_sized: Vec<(usize, u64)> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| (index, entry.cache.cached_bytes()))
        .collect();
    product_sized.sort_unstable_by_key(|&(_, size)| std::cmp::Reverse(size));
    for (index, _) in product_sized {
        if total <= budget_bytes {
            break;
        }
        let before = entries[index].cache.cached_bytes();
        entries[index].cache.drop_products();
        let after = entries[index].cache.cached_bytes();
        total = total.saturating_sub(before - after);
    }
    retained_tracker.store(total, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_evicts_before_return_and_reencoding_preserves_size() {
        let bytes = crate::testutil::jpeg_page_pdf_bytes(640, 480, 95);
        let mut document = Document::load_mem(&bytes).unwrap();
        let ids: Vec<_> = document
            .objects
            .iter()
            .filter_map(|(id, object)| {
                object
                    .as_stream()
                    .ok()
                    .filter(|stream| {
                        stream
                            .dict
                            .get(b"Subtype")
                            .and_then(Object::as_name)
                            .is_ok_and(|name| name == b"Image")
                    })
                    .map(|_| *id)
            })
            .collect();
        let mut entries = take_image_search_entries(
            &mut document,
            &ids,
            &HashSet::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        assert!(!entries.is_empty());
        let runtime = SearchRuntime {
            settings: CompressionSettings::from_sources(None, Default::default()),
            skip_policy: SkipPolicy::for_document(entries.len(), false),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            task_id: "cache-test".to_string(),
            cache_budget_bytes: BITMAP_CACHE_MAX_BUDGET_BYTES,
            retained_cache_bytes: Arc::new(AtomicU64::new(0)),
        };
        let params = RoundParams {
            quality: 55,
            edge: 400,
        };
        let mut resizer = fast_image_resize::Resizer::new();
        for entry in &mut entries {
            // Force eviction on a small fixture instead of allocating hundreds of MB.
            entry.cache_budget = 1;
            let first = probe_image_at(entry, params, &runtime, &mut resizer).unwrap();
            assert!(
                entry.cache.cached_bytes() <= 1,
                "evict before the worker can enqueue this entry"
            );
            let second = probe_image_at(entry, params, &runtime, &mut resizer).unwrap();
            assert_eq!(first, second);
            assert!(entry.cache.cached_bytes() <= 1);
        }
    }

    #[test]
    fn global_budget_retains_large_images_over_tiny_ones() {
        let large_bytes = crate::testutil::jpeg_page_pdf_bytes(640, 480, 95);
        let small_bytes = crate::testutil::jpeg_page_pdf_bytes(640, 120, 95);
        let mut doc_large = Document::load_mem(&large_bytes).unwrap();
        let mut doc_small = Document::load_mem(&small_bytes).unwrap();
        let find_img = |doc: &Document| -> Vec<ObjectId> {
            doc.objects
                .iter()
                .filter_map(|(id, obj)| {
                    obj.as_stream()
                        .ok()
                        .filter(|s| {
                            matches!(s.dict.get(b"Subtype"), Ok(Object::Name(n)) if n.as_slice() == b"Image")
                        })
                        .map(|_| *id)
                })
                .collect()
        };
        let large_ids = find_img(&doc_large);
        let small_ids = find_img(&doc_small);
        let mut entries = take_image_search_entries(
            &mut doc_large,
            &large_ids,
            &HashSet::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        entries.extend(take_image_search_entries(
            &mut doc_small,
            &small_ids,
            &HashSet::new(),
            &HashMap::new(),
            &HashMap::new(),
        ));
        assert_eq!(entries.len(), 2);

        // Probe both with generous budget first so both populate their bitmaps.
        let runtime = SearchRuntime {
            settings: CompressionSettings::from_sources(None, Default::default()),
            skip_policy: SkipPolicy::for_document(64, false),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            task_id: "hetero".to_string(),
            cache_budget_bytes: BITMAP_CACHE_MAX_BUDGET_BYTES,
            retained_cache_bytes: Arc::new(AtomicU64::new(0)),
        };
        let params = RoundParams {
            quality: 50,
            edge: 400,
        };
        let mut resizer = fast_image_resize::Resizer::new();
        for entry in &mut entries {
            probe_image_at(entry, params, &runtime, &mut resizer).unwrap();
        }
        let large_cached = entries[0].cache.cached_bitmap_bytes().unwrap_or(0);
        let small_cached = entries[1].cache.cached_bitmap_bytes().unwrap_or(0);
        assert!(large_cached > small_cached && small_cached > 0);

        // Enforce a budget that fits the large bitmap but not both: the large
        // bitmap must be kept while the tiny one is evicted.
        let tracker = AtomicU64::new(large_cached + small_cached);
        enforce_bitmap_cache_budget(&mut entries, large_cached, &tracker);
        assert!(
            entries[0].cache.cached_bitmap_bytes().is_some(),
            "large image bitmap must stay cached"
        );
        assert!(
            entries[1].cache.cached_bitmap_bytes().is_none(),
            "small image bitmap should be evicted first"
        );
        assert_eq!(
            tracker.load(Ordering::Relaxed),
            entries[0].cache.cached_bytes()
        );
    }
}
