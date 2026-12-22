//! Target-size compression — search quality/edge parameters until the output
//! fits a byte budget, or return the best effort.
//! 目标大小压缩 — 搜索质量/边长参数直到输出满足字节预算，否则尽力而为。
//!
//! The search avoids re-running the full pipeline per probe:
//! 1. The document is loaded and prepared **once** (dedupe, stream
//!    compression, metadata removal) — those parts never change between
//!    probes.
//! 2. A zero-allocation baseline count (`CountingWriter::sink`) of the
//!    prepared document fixes the size of the non-image remainder plus
//!    per-object framing, a constant across rounds.
//! 3. Each probe round only re-encodes images on a persistent worker pool
//!    (reusing worker threads and per-worker SIMD resizers across rounds;
//!    decoded planes stay cached within a linked memory budget) and sums the
//!    encoded bytes in memory. No disk writes until the end.
//! 4. Fast floor-feasibility checks shrink infeasible edges early, and guarded
//!    log-space interpolation converges within `[lo, hi]` in far fewer rounds
//!    than blind bisection.
//! 5. Clear-margin intermediate fits defer `save_modern` until the boundary /
//!    convergence; the winning round's compressed streams are retained and
//!    moved by value into `document.objects` for a single final `save_modern`
//!    (zero single-threaded re-encoding and zero `Stream::clone()`).

use std::{
    collections::HashMap,
    fs,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::Instant,
};

use lopdf::{Document, ObjectId};

use super::compressor::{
    build_output_path, ensure_input_size_supported, estimated_decoded_bitmap_bytes,
    image_worker_count_with_budget, prepare_document, CompressionStats,
};
use super::encode::{longest_edge, ImageOptimization, SkipPolicy};
use super::ensure_not_cancelled;
use super::search::{
    apply_optimizations_for_verification, commit_winning_optimizations, compute_cache_budget_bytes,
    enforce_bitmap_cache_budget, probe_image_at, take_image_search_entries, ImageSearchEntry,
    RoundParams, SearchRuntime, TARGET_SEARCH_TOTAL_MEMORY_BUDGET_BYTES,
};
use super::settings::CompressionSettings;
use super::workers::PersistentWorkerPool;
use super::CountingWriter;
use crate::{
    error::AppError,
    models::{BackendNotice, CompressionResponse, ProgressUpdate},
};

/// Lower bound of the quality binary search. Below this, JPEG artifacts
/// destroy the document; the edge shrink takes over instead.
const MIN_SEARCH_QUALITY: u8 = 15;

/// Upper bound of the quality search. The JPEG encoder's domain tops out at
/// 100 and the per-round quality allocator clamps there anyway, so the range
/// must start at 100: starting at u8::MAX made the first two probes both
/// encode at an effective 100 (wasting one of twelve attempts) while the
/// notices reported a bogus "quality 255" outside the documented domain.
const MAX_SEARCH_QUALITY: u8 = 100;

/// Upper bound on probe attempts before settling for the best effort. Each
/// probe re-encodes from cached decodes, so a generous cap buys tighter
/// convergence without a proportional runtime cost.
const MAX_ATTEMPTS: usize = 12;

/// Never shrink the max edge below this while fighting for a budget.
const MIN_SEARCH_EDGE: u16 = 400;

/// Compress `path` so the output fits within `target_bytes` when possible.
///
/// Probes run in memory (see the module docs); when the budget cannot be met,
/// the smallest achievable result is produced with a warning notice.
/// Compress `path` so the output fits within `target_bytes` when possible.
///
/// Probes run in memory (see the module docs); when the budget cannot be met,
/// the smallest achievable result is produced with a warning notice.
/// Search rounds apply per-image quality allocation by content detail —
/// the probe estimate and the materialized bytes stay byte-identical.
/// 密码与加密语义同 `compress_pdf_with_progress`。
pub fn compress_pdf_to_target_size<P, F>(
    path: P,
    password: Option<&str>,
    target_bytes: u64,
    settings: CompressionSettings,
    cancel_flag: Arc<AtomicBool>,
    report_progress: &mut F,
) -> Result<CompressionResponse, AppError>
where
    P: AsRef<Path>,
    F: FnMut(ProgressUpdate),
{
    if target_bytes == 0 {
        return Err(AppError::Config(
            "Target size must be greater than zero bytes.".to_string(),
        ));
    }

    let started_at = Instant::now();
    let path_ref = path.as_ref();
    let task_id = path_ref.to_string_lossy();
    ensure_not_cancelled(&cancel_flag, &task_id)?;
    report_progress(ProgressUpdate::new("compressing", 5.0));

    // --- Validate input & read file metadata ---
    let input_path = super::validate_input_path(path_ref)?;
    let original_size_bytes = fs::metadata(&input_path)?.len();
    ensure_input_size_supported(original_size_bytes)?;
    // The final file lands next to the source with the regular naming.
    let output_path = build_output_path(&input_path, &settings)?;
    // Same placeholder hygiene as the plain compressor: a failed or
    // cancelled search must not leave the empty claimed name behind.
    let _claim_guard = super::compressor::OutputClaimGuard(output_path.clone());

    let run = run_target_size_search(
        TargetSource::File {
            input_path: &input_path,
            original_size_bytes,
        },
        TargetSink::File {
            output_path: &output_path,
        },
        password,
        settings,
        &cancel_flag,
        &task_id,
        started_at,
        target_bytes,
        report_progress,
    )?;

    Ok(run.response)
}

/// Bytes-pipeline twin of [`compress_pdf_to_target_size`] (0.9.0): the same
/// in-memory search with the pipe's output semantics — no probe file ever
/// touches the disk, and a result that cannot beat the input passes the
/// original bytes through so downstream stages always receive a valid PDF.
/// The CLI's `compress - --stdout --target-size` mode runs on this.
pub fn compress_pdf_bytes_to_target_size<F>(
    input: Vec<u8>,
    password: Option<&str>,
    target_bytes: u64,
    settings: CompressionSettings,
    cancel_flag: Arc<AtomicBool>,
    report_progress: &mut F,
) -> Result<super::compressor::BytesCompressionOutcome, AppError>
where
    F: FnMut(ProgressUpdate),
{
    if target_bytes == 0 {
        return Err(AppError::Config(
            "Target size must be greater than zero bytes.".to_string(),
        ));
    }

    const PIPE_TASK_ID: &str = "<stdin>";
    let started_at = Instant::now();
    ensure_not_cancelled(&cancel_flag, PIPE_TASK_ID)?;
    report_progress(ProgressUpdate::new("compressing", 5.0));

    let run = run_target_size_search(
        TargetSource::Bytes(input),
        TargetSink::Bytes,
        password,
        settings,
        &cancel_flag,
        PIPE_TASK_ID,
        started_at,
        target_bytes,
        report_progress,
    )?;

    Ok(super::compressor::BytesCompressionOutcome {
        bytes: run.bytes.expect("the bytes sink always yields bytes"),
        response: run.response,
    })
}

/// Where the search's input document comes from.
enum TargetSource<'a> {
    File {
        input_path: &'a Path,
        original_size_bytes: u64,
    },
    /// Owned so the final passthrough can hand the original bytes back
    /// without a copy.
    Bytes(Vec<u8>),
}

/// Where materialized probe rounds go: the file path writes (and removes
/// non-improving outputs), the bytes sink keeps the serialized round in
/// memory.
#[derive(Clone, Copy)]
enum TargetSink<'a> {
    File { output_path: &'a Path },
    Bytes,
}

/// Result of a completed target-size run: the response plus, in bytes mode,
/// the payload destined for the pipe.
struct TargetRunOutput {
    response: CompressionResponse,
    bytes: Option<Vec<u8>>,
}

/// The search itself, shared by both public entries: load once, prepare,
/// fix the non-image baseline, then bisect quality (shrinking the edge when
/// the whole range is over budget) and materialize each fitting round for
/// real-budget verification. See the module docs for the size model.
#[allow(clippy::too_many_arguments)]
fn run_target_size_search<F>(
    source: TargetSource<'_>,
    sink: TargetSink<'_>,
    password: Option<&str>,
    settings: CompressionSettings,
    cancel_flag: &Arc<AtomicBool>,
    task_id: &str,
    started_at: Instant,
    target_bytes: u64,
    report_progress: &mut F,
) -> Result<TargetRunOutput, AppError>
where
    F: FnMut(ProgressUpdate),
{
    // --- Load the document once for the whole search ---
    ensure_not_cancelled(cancel_flag, task_id)?;
    let password_attempted = password.is_some_and(|value| !value.is_empty());
    let (mut document, original_size_bytes, passthrough_input) = match source {
        TargetSource::File {
            input_path,
            original_size_bytes,
        } => {
            ensure_input_size_supported(original_size_bytes)?;
            (
                super::load_document(input_path, password)?,
                original_size_bytes,
                None,
            )
        }
        TargetSource::Bytes(bytes) => {
            let size = bytes.len() as u64;
            ensure_input_size_supported(size)?;
            let document = super::load_document_mem(&bytes, password)?;
            (document, size, Some(bytes))
        }
    };
    let mut stats = CompressionStats {
        decrypted_with_empty_password: super::ensure_not_encrypted(
            &mut document,
            password_attempted,
        )?,
        ..CompressionStats::default()
    };

    // Same percent-cap resolution as the single-pass entries: the preset's
    // percent against this document's largest image edge (mostly cosmetic
    // here — the search spans the full range — but keeps the materialized
    // notice and skip policy honest about the starting posture).
    let mut settings = settings;
    settings.resolve_max_image_size_px(super::compressor::document_max_image_edge(&document));

    // --- Preparation shared by every probe round ---
    let preparation = prepare_document(
        &mut document,
        &settings,
        cancel_flag,
        &mut stats,
        report_progress,
        task_id,
    )?;

    // --- Baseline: the prepared document with images still in place ---
    // Non-image content and per-object framing are constant across rounds,
    // so one zero-allocation CountingWriter serialization fixes the additive
    // constant of the size model without buffering the entire PDF in memory.
    // Pruning (but not renumbering — the scan's object ids must stay valid
    // for the take below) matches the final save's object set; the residual
    // id-width drift is a few bytes per object and covered by verification.
    ensure_not_cancelled(cancel_flag, task_id)?;
    document.prune_objects();
    let mut baseline_counter = CountingWriter::sink();
    document
        .save_modern(&mut baseline_counter)
        .map_err(|e| AppError::PdfBuild(format!("Failed to estimate the output size: {e}")))?;
    let baseline_bytes = baseline_counter.bytes_written();

    // --- Move the image objects out as cached search entries ---
    let mut entries = take_image_search_entries(
        &mut document,
        &preparation.image_object_ids,
        &preparation.shared_smask_ids,
        &preparation.color_space_by_image,
        &preparation.jbig2_globals_by_image,
    );
    let original_image_bytes: u64 = entries
        .iter()
        .map(|entry| original_entry_bytes(entry) as u64)
        .sum();
    let constant_bytes = baseline_bytes.saturating_sub(original_image_bytes);

    // --- Linked memory budget + persistent worker pool across rounds ---
    // Reserve the cache budget first, then size the worker pool from the
    // remaining budget so retained bitmaps and active worker transient peaks
    // stay under one combined ceiling. Workers persist across probe rounds
    // (each holding one reusable SIMD Resizer), avoiding repeated thread
    // creation and glibc malloc arena accumulation.
    let cache_budget_bytes = compute_cache_budget_bytes(&entries);
    let worker_memory_budget = TARGET_SEARCH_TOTAL_MEMORY_BUDGET_BYTES
        .saturating_sub(cache_budget_bytes)
        .max(TARGET_SEARCH_TOTAL_MEMORY_BUDGET_BYTES / 2);
    let max_bitmap_estimate = entries
        .iter()
        .map(|entry| estimated_decoded_bitmap_bytes(&entry.stream))
        .max()
        .unwrap_or(0);
    let worker_count = image_worker_count_with_budget(
        entries.len().max(1),
        max_bitmap_estimate,
        worker_memory_budget,
    );

    let skip_policy = SkipPolicy::for_document(entries.len(), settings.grayscale);
    let runtime = Arc::new(SearchRuntime {
        settings: settings.clone(),
        skip_policy,
        cancel_flag: Arc::clone(cancel_flag),
        task_id: task_id.to_string(),
        cache_budget_bytes,
        retained_cache_bytes: Arc::new(AtomicU64::new(0)),
    });
    let mut executor = ProbeExecutor::new(entries.len(), worker_count, Arc::clone(&runtime));
    let materialize_context = MaterializeContext {
        settings: &settings,
        sink,
        original_size_bytes,
        started_at,
        cancel_flag,
        task_id,
    };

    // Framing margin for deferring intermediate `save_modern` verifications:
    // dictionary shape shifts and xref width changes stay well below 2% of
    // target + 128 B/image + 8 KiB, so clear-margin intermediate fits skip
    // full PDF serialization until the search approaches the boundary or
    // converges. Final commit ALWAYS verifies exact bytes via `save_modern`.
    let verify_margin = (entries.len() as u64)
        .saturating_mul(128)
        .saturating_add(8 * 1024)
        .max(target_bytes / 50);

    // --- Parameter search ---
    let mut lo = i32::from(MIN_SEARCH_QUALITY);
    let mut hi = i32::from(MAX_SEARCH_QUALITY);
    let mut edge = start_search_edge(&entries);
    let mut edge_state = EdgeSearchState::default();
    let mut prev_edge: Option<PrevEdgeSample> = None;
    let mut best: Option<SavedRound> = None;
    // Previous probe (params, estimate, fits) for quality-blind detection.
    let mut previous_probe: Option<(RoundParams, u64, bool)> = None;
    let mut probe_floor_next = false;
    // Smallest estimated probe (with its already-compressed streams) — the
    // best-effort fallback when nothing fits, avoiding any final re-encode.
    let mut smallest_probe: Option<SavedRound> = None;
    let mut attempts = 0usize;

    while attempts < MAX_ATTEMPTS {
        if cancel_flag.load(Ordering::Relaxed) {
            return Err(AppError::Cancelled(task_id.to_string()));
        }

        if lo > hi {
            if best.is_some() {
                if let Some(candidate) = best.as_ref().filter(|c| c.verified_bytes.is_none()) {
                    report_progress(ProgressUpdate::new("writing", 92.0));
                    let failed_params = candidate.params;
                    let verified = verify_round_bytes(
                        &mut document,
                        &mut entries,
                        &candidate.optimizations,
                        failed_params,
                        &materialize_context,
                        &mut stats,
                    )?;
                    if verified <= target_bytes {
                        if let Some(candidate) = best.as_mut() {
                            candidate.verified_bytes = Some(verified);
                        }
                        break;
                    }
                    // Optimistic intermediate fit exceeded the budget once
                    // real PDF framing was included: narrow the ceiling and
                    // keep searching below this quality.
                    let failed_q = i32::from(failed_params.quality);
                    let displaced = best.take();
                    if smallest_probe
                        .as_ref()
                        .is_none_or(|s| verified < s.estimated_bytes)
                    {
                        if let Some(mut round) = displaced {
                            round.estimated_bytes = verified;
                            smallest_probe = Some(round);
                        }
                    }
                    lo = i32::from(MIN_SEARCH_QUALITY);
                    hi = failed_q - 1;
                    edge_state.best_fit = None;
                    edge_state.lowest_miss = Some((failed_q, verified));
                    previous_probe = Some((failed_params, verified, false));
                    probe_floor_next = false;
                    continue;
                }
                break;
            }
            if edge <= MIN_SEARCH_EDGE {
                break;
            }
            // The entire quality range is over budget at this edge — record
            // the floor/top image byte observations for area-ratio prediction
            // on the newly shrunk edge and reset the quality range.
            let floor_img = edge_state
                .lowest_miss
                .map(|(_, bytes)| bytes.saturating_sub(constant_bytes))
                .unwrap_or(0);
            prev_edge = Some(PrevEdgeSample {
                edge,
                floor_image_bytes: floor_img,
                top_image_bytes: edge_state
                    .top_bytes
                    .map(|bytes| bytes.saturating_sub(constant_bytes)),
            });
            edge = shrink_search_edge(edge);
            lo = i32::from(MIN_SEARCH_QUALITY);
            hi = i32::from(MAX_SEARCH_QUALITY);
            edge_state = EdgeSearchState::default();
            probe_floor_next = false;
        }

        let quality = if probe_floor_next {
            probe_floor_next = false;
            lo as u8
        } else {
            choose_next_quality(
                attempts,
                lo,
                hi,
                target_bytes,
                constant_bytes,
                edge,
                &edge_state,
                prev_edge,
            )
        };
        let params = RoundParams { quality, edge };
        attempts += 1;

        let percent = (10.0 + 10.0 * attempts as f32).min(90.0);
        report_progress(
            ProgressUpdate::new("compressing", percent).with_message(
                BackendNotice::new(
                    "compress.note.targetAttempt",
                    "neutral",
                    format!(
                        "Fitting to the target size: trying JPEG quality {} (attempt {attempts}).",
                        params.quality
                    ),
                )
                .with_value("quality", params.quality.to_string())
                .with_value("attempt", attempts.to_string()),
            ),
        );

        let (probe_image_bytes, round_optimizations) =
            executor.run_round(&mut entries, params, &runtime)?;
        let estimated = constant_bytes + probe_image_bytes as u64;

        let mut fits = false;
        let mut observed_bytes = estimated;
        if estimated <= target_bytes {
            let near_boundary = estimated.saturating_add(verify_margin) > target_bytes
                || i32::from(params.quality) >= hi
                || attempts >= MAX_ATTEMPTS;
            if near_boundary {
                report_progress(ProgressUpdate::new("writing", 92.0));
                let verified = verify_round_bytes(
                    &mut document,
                    &mut entries,
                    &round_optimizations,
                    params,
                    &materialize_context,
                    &mut stats,
                )?;
                observed_bytes = verified;
                fits = verified <= target_bytes;
                if fits {
                    best = Some(SavedRound {
                        params,
                        optimizations: round_optimizations,
                        estimated_bytes: estimated,
                        verified_bytes: Some(verified),
                    });
                } else if best.is_none()
                    && smallest_probe
                        .as_ref()
                        .is_none_or(|s| verified < s.estimated_bytes)
                {
                    smallest_probe = Some(SavedRound {
                        params,
                        optimizations: round_optimizations,
                        estimated_bytes: verified,
                        verified_bytes: Some(verified),
                    });
                }
            } else {
                // Clear margin below target with room left to raise quality:
                // keep the compressed streams in `best` and defer `save_modern`
                // until convergence or the boundary zone.
                fits = true;
                best = Some(SavedRound {
                    params,
                    optimizations: round_optimizations,
                    estimated_bytes: estimated,
                    verified_bytes: None,
                });
            }
        } else if best.is_none()
            && smallest_probe
                .as_ref()
                .is_none_or(|s| estimated < s.estimated_bytes)
        {
            smallest_probe = Some(SavedRound {
                params,
                optimizations: round_optimizations,
                estimated_bytes: estimated,
                verified_bytes: None,
            });
        }

        edge_state.record(params.quality, observed_bytes, fits);

        // Quality-blind round detection: a round whose encoded contribution
        // ignores quality (G4 products or skipped-only documents) yields
        // byte-identical estimates across qualities. Two consecutive misses at
        // high qualities can also happen on an already-compact JPEG that only
        // beats its original at low quality, so before collapsing the edge we
        // always probe the quality floor (`lo`) at the current edge first.
        let same_miss =
            previous_probe.is_some_and(|(previous, previous_estimate, previous_fits)| {
                previous.edge == params.edge
                    && previous_estimate == estimated
                    && !previous_fits
                    && !fits
            });
        let blind_miss = same_miss && i32::from(params.quality) <= lo;
        let blind_fit =
            previous_probe.is_some_and(|(previous, previous_estimate, previous_fits)| {
                previous.edge == params.edge
                    && previous_estimate == estimated
                    && previous_fits
                    && fits
            });
        let (next_lo, next_hi) = if blind_miss {
            (lo, lo - 1)
        } else if blind_fit {
            (hi + 1, hi)
        } else {
            if same_miss && i32::from(params.quality) > lo {
                probe_floor_next = true;
            }
            update_quality_range(lo, hi, i32::from(params.quality), fits)
        };
        lo = next_lo;
        hi = next_hi;
        previous_probe = Some((params, estimated, fits));
    }

    // Release worker threads and their SIMD resizer buffers before final save.
    drop(executor);

    // --- Finish: zero-reencode commit of the winning (or smallest) round ---
    let met = best.as_ref().map(|round| round.params);
    let winner = match best.or(smallest_probe) {
        Some(round) => round,
        None => {
            // Defensive fallback (only reachable if MAX_ATTEMPTS == 0).
            let fallback_params = RoundParams {
                quality: MIN_SEARCH_QUALITY,
                edge,
            };
            let mut resizer = fast_image_resize::Resizer::new();
            let mut optimizations = HashMap::with_capacity(entries.len());
            for entry in &mut entries {
                probe_image_at(entry, fallback_params, &runtime, &mut resizer)?;
                if let Some(opt) = entry.take_last_optimization(fallback_params) {
                    optimizations.insert(entry.object_id, opt);
                }
            }
            SavedRound {
                params: fallback_params,
                optimizations,
                estimated_bytes: 0,
                verified_bytes: None,
            }
        }
    };

    report_progress(ProgressUpdate::new("writing", 92.0));
    let mut run = commit_final_round(
        &mut document,
        entries,
        winner,
        &materialize_context,
        &mut stats,
    )?;

    let met = met.filter(|_| run.response.compressed_size_bytes <= target_bytes as f64);
    run.response = with_target_notice(run.response, target_bytes, met);

    // --- Pipe sink: never hand downstream more than the input ---
    // The file path's "remove a non-improving output" rule becomes the
    // passthrough: a best-effort result that still cannot beat the original
    // yields the caller's bytes back (same rule as the single-pass pipe).
    if matches!(sink, TargetSink::Bytes) {
        if let Some(serialized) = run.bytes.as_ref().filter(|bytes| {
            bytes.len() as u64 >= original_size_bytes && passthrough_input.is_some()
        }) {
            if let Some(original) = passthrough_input {
                run.response.notices.insert(
                    0,
                    BackendNotice::new(
                        "compress.warning.outputNotSmaller",
                        "warning",
                        format!(
                            "Optimization could not beat the original {original_size_bytes} bytes \
                             (best result: {} bytes); the original bytes were passed through.",
                            serialized.len()
                        ),
                    )
                    .with_value("originalBytes", original_size_bytes.to_string())
                    .with_value("bestBytes", serialized.len().to_string()),
                );
                run.bytes = Some(original);
            }
        }

        // The pipe counters must describe the bytes actually emitted,
        // whichever branch won. The non-search pipe path computes the same
        // triple; without this the target-size bytes path reported
        // `outputWasSmaller: false, savedBytes: 0` alongside a success
        // notice even when the output was a fraction of the input.
        let final_size = run.bytes.as_ref().map_or(0, Vec::len) as u64;
        run.response.compressed_size_bytes = final_size as f64;
        let saved_bytes = original_size_bytes.saturating_sub(final_size);
        run.response.saved_bytes = saved_bytes as f64;
        run.response.savings_percent = if original_size_bytes == 0 {
            0.0
        } else {
            (saved_bytes as f32 / original_size_bytes as f32) * 100.0
        };
        run.response.output_was_smaller = final_size < original_size_bytes;
    }

    Ok(run)
}

/// Compressed per-image outputs retained from a winning (or smallest) probe
/// round so final commit moves them straight into `document.objects` without
/// single-threaded re-encoding.
struct SavedRound {
    params: RoundParams,
    optimizations: HashMap<ObjectId, ImageOptimization>,
    estimated_bytes: u64,
    verified_bytes: Option<u64>,
}

/// Everything the verify/commit steps need besides the document and entries.
struct MaterializeContext<'a> {
    settings: &'a CompressionSettings,
    sink: TargetSink<'a>,
    original_size_bytes: u64,
    started_at: Instant,
    cancel_flag: &'a Arc<AtomicBool>,
    task_id: &'a str,
}

/// Observed probe state at the current search edge for fast floor-feasibility
/// checks and guarded log-space interpolation.
#[derive(Default, Clone, Copy)]
struct EdgeSearchState {
    best_fit: Option<(i32, u64)>,
    lowest_miss: Option<(i32, u64)>,
    top_bytes: Option<u64>,
    probes_at_edge: usize,
    probed_floor: bool,
    last_bracket_side: Option<bool>,
    same_side_streak: usize,
}

impl EdgeSearchState {
    fn record(&mut self, quality: u8, bytes: u64, fits: bool) {
        let q = i32::from(quality);
        if quality == MAX_SEARCH_QUALITY {
            self.top_bytes = Some(bytes);
        }
        if quality == MIN_SEARCH_QUALITY {
            self.probed_floor = true;
        }
        self.probes_at_edge += 1;
        if fits {
            if self.best_fit.is_none_or(|(best_q, _)| q > best_q) {
                self.best_fit = Some((q, bytes));
            }
        } else if self.lowest_miss.is_none_or(|(miss_q, _)| q < miss_q) {
            self.lowest_miss = Some((q, bytes));
        }
        if self.best_fit.is_some() && self.lowest_miss.is_some() {
            if self.last_bracket_side == Some(fits) {
                self.same_side_streak += 1;
            } else {
                self.last_bracket_side = Some(fits);
                self.same_side_streak = 1;
            }
        }
    }
}

/// Observations from the previous (larger) edge used to predict feasibility at
/// the newly shrunk edge via area scaling `(edge_new / edge_old)^2`.
#[derive(Clone, Copy)]
struct PrevEdgeSample {
    edge: u16,
    floor_image_bytes: u64,
    top_image_bytes: Option<u64>,
}

/// Log-space interpolation of JPEG quality between two measured `(q, image_bytes)`
/// points (JPEG rate-distortion scales superlinearly with quality).
fn interpolate_quality(q_lo: i32, b_lo: u64, q_hi: i32, b_hi: u64, target: u64) -> i32 {
    let frac = if b_lo > 0 && b_hi > b_lo && target > b_lo && target < b_hi {
        let ln_lo = (b_lo as f64).ln();
        let ln_hi = (b_hi as f64).ln();
        let ln_t = (target as f64).ln();
        ((ln_t - ln_lo) / (ln_hi - ln_lo)).clamp(0.0, 1.0)
    } else {
        let span = b_hi.saturating_sub(b_lo).max(1) as f64;
        (target.saturating_sub(b_lo) as f64 / span).clamp(0.0, 1.0)
    };
    (q_lo as f64 + frac * (q_hi - q_lo) as f64).round() as i32
}

/// Choose the next quality to probe within `[lo, hi]`:
/// 1. First attempt starts at `hi` (`MAX_SEARCH_QUALITY`) so generous budgets
///    finish in one probe.
/// 2. After an edge shrink, area-ratio scaling `(edge_new / edge_old)^2`
///    predicts whether `MIN_SEARCH_QUALITY` can fit; if not, probe the floor
///    immediately so infeasible edges shrink in 1 probe instead of 7.
/// 3. Before any fit at the current edge, a steep overshoot (>3× image budget)
///    or two consecutive misses probes `MIN_SEARCH_QUALITY` immediately.
/// 4. Inside an active `[best_fit, lowest_miss]` bracket, use guarded
///    log-space interpolation clamped to `[lo, hi]`, falling back to midpoint
///    whenever the same side updates twice in a row (preventing stagnation).
#[allow(clippy::too_many_arguments)]
fn choose_next_quality(
    attempts: usize,
    lo: i32,
    hi: i32,
    target_bytes: u64,
    constant_bytes: u64,
    edge: u16,
    edge_state: &EdgeSearchState,
    prev_edge: Option<PrevEdgeSample>,
) -> u8 {
    let min_q = i32::from(MIN_SEARCH_QUALITY);
    let max_q = i32::from(MAX_SEARCH_QUALITY);
    if lo >= hi {
        return lo.min(hi).clamp(min_q, max_q) as u8;
    }

    // Newly shrunk edge: use area ratio against previous edge's observations.
    if let Some(prev) = prev_edge.filter(|_| edge_state.probes_at_edge == 0) {
        let area = (f64::from(edge) / f64::from(prev.edge.max(1))).powi(2);
        let pred_floor_img = (prev.floor_image_bytes as f64 * area).round() as u64;
        if constant_bytes.saturating_add(pred_floor_img) > target_bytes {
            return MIN_SEARCH_QUALITY;
        }
        if let Some(top_img) = prev.top_image_bytes {
            let pred_top_img = (top_img as f64 * area).round() as u64;
            if constant_bytes.saturating_add(pred_top_img) <= target_bytes {
                return hi.clamp(min_q, max_q) as u8;
            }
            let img_budget = target_bytes.saturating_sub(constant_bytes).max(1);
            if pred_top_img > pred_floor_img {
                let pred =
                    interpolate_quality(min_q, pred_floor_img, max_q, pred_top_img, img_budget);
                return pred.clamp(lo, hi).clamp(min_q, max_q) as u8;
            }
        }
        return ((lo + hi) / 2).clamp(min_q, max_q) as u8;
    }

    if attempts == 0 {
        return hi.clamp(min_q, max_q) as u8;
    }

    // No fitting probe at this edge yet: check floor feasibility early.
    if edge_state.best_fit.is_none() {
        if !edge_state.probed_floor {
            let image_budget = target_bytes.saturating_sub(constant_bytes);
            let far_over_budget = edge_state.lowest_miss.is_some_and(|(_, miss_bytes)| {
                let miss_img = miss_bytes.saturating_sub(constant_bytes);
                image_budget == 0 || miss_img > image_budget.saturating_mul(3)
            });
            if far_over_budget || edge_state.probes_at_edge >= 2 {
                return lo.clamp(min_q, max_q) as u8;
            }
        }
        return ((lo + hi) / 2).clamp(min_q, max_q) as u8;
    }

    // Active two-sided bracket: guarded log-space interpolation with midpoint
    // fallback if two consecutive updates landed on the same side.
    if let (Some((q_lo, b_lo)), Some((q_hi, b_hi))) = (edge_state.best_fit, edge_state.lowest_miss)
    {
        if edge_state.same_side_streak >= 2
            || b_hi <= b_lo
            || target_bytes <= b_lo
            || target_bytes >= b_hi
        {
            return ((lo + hi) / 2).clamp(min_q, max_q) as u8;
        }
        let img_lo = b_lo.saturating_sub(constant_bytes).max(1);
        let img_hi = b_hi.saturating_sub(constant_bytes).max(img_lo + 1);
        let img_target = target_bytes.saturating_sub(constant_bytes).max(1);
        let pred = interpolate_quality(q_lo, img_lo, q_hi, img_hi, img_target);
        return pred.clamp(lo, hi).clamp(min_q, max_q) as u8;
    }

    // Have a fit (e.g. floor fit on a shrunk edge) but no upper miss yet.
    if edge_state.best_fit.is_some_and(|(_, fit_bytes)| {
        fit_bytes.saturating_mul(10) <= target_bytes.saturating_mul(6)
    }) {
        return hi.clamp(min_q, max_q) as u8;
    }
    ((lo + hi) / 2).clamp(min_q, max_q) as u8
}

/// Quality to probe next under plain bisection: the upper bound on the first
/// attempt, then the midpoint of the remaining range. Kept as the reference
/// baseline for unit tests.
#[cfg(test)]
fn next_quality(attempts: usize, lo: i32, hi: i32) -> u8 {
    let quality = if attempts == 0 { hi } else { (lo + hi) / 2 };
    quality.clamp(i32::from(MIN_SEARCH_QUALITY), i32::from(MAX_SEARCH_QUALITY)) as u8
}

/// Range update after probing `quality`: a fit raises the floor (the leftover
/// budget may allow higher quality), a miss lowers the ceiling.
fn update_quality_range(lo: i32, hi: i32, quality: i32, fits: bool) -> (i32, i32) {
    if fits {
        (quality + 1, hi)
    } else {
        (lo, quality - 1)
    }
}

/// Edge for the next battle round: three quarters of the current edge,
/// floored at `MIN_SEARCH_EDGE`.
fn shrink_search_edge(edge: u16) -> u16 {
    ((u32::from(edge) * 3 / 4).max(u32::from(MIN_SEARCH_EDGE))) as u16
}

/// Starting edge for the search: the document's own largest image edge, so
/// the first rounds never downscale (each image is clamped to its own edge
/// anyway). Shrinking kicks in only when the budget demands it.
fn start_search_edge(entries: &[ImageSearchEntry]) -> u16 {
    entries
        .iter()
        .filter_map(|entry| longest_edge(&entry.stream))
        .max()
        .map_or(MIN_SEARCH_EDGE, |edge| {
            edge.clamp(u32::from(MIN_SEARCH_EDGE), u32::from(u16::MAX)) as u16
        })
}

/// Untouched byte footprint of an entry's streams.
fn original_entry_bytes(entry: &ImageSearchEntry) -> usize {
    entry.stream.content.len()
        + entry
            .smask
            .as_ref()
            .map_or(0, |(_, mask)| mask.content.len())
}

fn reset_image_stats(stats: &mut CompressionStats) {
    stats.images_recompressed = 0;
    stats.images_skipped = 0;
    stats.images_bilevel_encoded = 0;
    stats.image_skip_notices = 0;
    stats.suppressed_skip_notices = 0;
    stats.notices.clear();
}

/// Verify the exact serialized PDF byte size of a candidate round without
/// allocating a backing `Vec<u8>` or re-encoding any images. `entries` stay
/// intact so the search can continue if the round misses or gets superseded.
fn verify_round_bytes(
    document: &mut Document,
    entries: &mut [ImageSearchEntry],
    optimizations: &HashMap<ObjectId, ImageOptimization>,
    params: RoundParams,
    context: &MaterializeContext<'_>,
    stats: &mut CompressionStats,
) -> Result<u64, AppError> {
    reset_image_stats(stats);
    entries.sort_unstable_by_key(|entry| entry.object_id);
    apply_optimizations_for_verification(document, entries, optimizations, stats);

    let round_settings = CompressionSettings {
        image_quality: params.quality,
        max_image_size_px: params.edge,
        max_image_size_percent: None,
        ..context.settings.clone()
    };
    let response = super::compressor::count_serialized_and_build_response(
        document,
        context.original_size_bytes,
        context.started_at,
        &round_settings,
        stats,
        false,
    )?;
    ensure_not_cancelled(context.cancel_flag, context.task_id)?;
    Ok(response.compressed_size_bytes as u64)
}

/// Final zero-reencode commit: moves the winning compressed streams into
/// `document.objects` by value, drops all cached bitmaps, and runs a single
/// `save_modern` with unified `renumber_objects = true` for both File and
/// Bytes sinks.
fn commit_final_round(
    document: &mut Document,
    entries: Vec<ImageSearchEntry>,
    winner: SavedRound,
    context: &MaterializeContext<'_>,
    stats: &mut CompressionStats,
) -> Result<TargetRunOutput, AppError> {
    reset_image_stats(stats);
    commit_winning_optimizations(document, entries, winner.optimizations, stats);

    let final_settings = CompressionSettings {
        image_quality: winner.params.quality,
        max_image_size_px: winner.params.edge,
        // The search's rounds are absolute by construction.
        max_image_size_percent: None,
        ..context.settings.clone()
    };
    match context.sink {
        TargetSink::File { output_path } => {
            let response = super::compressor::save_and_build_response_with_renumber(
                document,
                output_path,
                context.original_size_bytes,
                context.started_at,
                &final_settings,
                stats,
                true,
                context.cancel_flag,
                context.task_id,
            )?;
            Ok(TargetRunOutput {
                response,
                bytes: None,
            })
        }
        TargetSink::Bytes => {
            let (serialized, mut response) = super::compressor::serialize_and_count(
                document,
                context.original_size_bytes,
                context.started_at,
                &final_settings,
                stats,
                true,
            )?;
            ensure_not_cancelled(context.cancel_flag, context.task_id)?;
            response.output_path = "<stdout>".to_string();
            Ok(TargetRunOutput {
                response,
                bytes: Some(serialized),
            })
        }
    }
}

/// Cross-round probe executor: either a single-thread reusable SIMD resizer or
/// a persistent worker pool whose threads each keep one reusable SIMD resizer
/// alive for the whole target-size search.
enum ProbeExecutor {
    Serial(fast_image_resize::Resizer),
    Parallel(
        PersistentWorkerPool<
            (ImageSearchEntry, RoundParams),
            (ImageSearchEntry, Result<usize, AppError>),
        >,
    ),
}

impl ProbeExecutor {
    fn new(entry_count: usize, worker_count: usize, runtime: Arc<SearchRuntime>) -> Self {
        if entry_count < 2 || worker_count <= 1 {
            return Self::Serial(fast_image_resize::Resizer::new());
        }
        let cancel = Arc::clone(&runtime.cancel_flag);
        let pool = PersistentWorkerPool::new(
            worker_count,
            worker_count,
            cancel,
            fast_image_resize::Resizer::new,
            move |resizer, (mut entry, params): (ImageSearchEntry, RoundParams)| {
                let contribution = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    probe_image_at(&mut entry, params, &runtime, resizer)
                }))
                .unwrap_or_else(|_| {
                    Err(AppError::PdfBuild(
                        "a target-size probe task panicked (hostile input or a bug)".into(),
                    ))
                });
                (entry, contribution)
            },
        );
        Self::Parallel(pool)
    }

    fn run_round(
        &mut self,
        entries: &mut Vec<ImageSearchEntry>,
        params: RoundParams,
        runtime: &SearchRuntime,
    ) -> Result<(usize, HashMap<ObjectId, ImageOptimization>), AppError> {
        // Schedule largest images first so heavy tasks start immediately and
        // claim the global bitmap cache budget ahead of tiny icons.
        entries.sort_unstable_by_key(|entry| {
            (
                std::cmp::Reverse(entry.stream.content.len()),
                entry.object_id,
            )
        });

        let mut total = 0usize;
        match self {
            Self::Serial(resizer) => {
                for entry in entries.iter_mut() {
                    total += probe_image_at(entry, params, runtime, resizer)?;
                }
            }
            Self::Parallel(pool) => {
                let queue: Vec<(ImageSearchEntry, RoundParams)> = std::mem::take(entries)
                    .into_iter()
                    .map(|entry| (entry, params))
                    .collect();
                let mut collected = Vec::with_capacity(queue.len());
                pool.run_batch(
                    queue,
                    &runtime.cancel_flag,
                    &runtime.task_id,
                    |(entry, contribution)| {
                        total += contribution?;
                        collected.push(entry);
                        Ok(())
                    },
                )?;
                *entries = collected;
            }
        }

        enforce_bitmap_cache_budget(
            entries,
            runtime.cache_budget_bytes,
            &runtime.retained_cache_bytes,
        );

        let mut optimizations = HashMap::with_capacity(entries.len());
        for entry in entries.iter_mut() {
            if let Some(opt) = entry.take_last_optimization(params) {
                optimizations.insert(entry.object_id, opt);
            }
        }
        Ok((total, optimizations))
    }
}

/// Prepend the target-met / best-effort notice to the response.
fn with_target_notice(
    mut response: CompressionResponse,
    target_bytes: u64,
    met: Option<RoundParams>,
) -> CompressionResponse {
    let target_kb = target_bytes / 1024;
    let notice = match met {
        Some(params) => BackendNotice::new(
            "compress.note.targetSizeMet",
            "success",
            format!(
                "Met the {target_kb} KB target size with JPEG quality {}.",
                params.quality
            ),
        )
        .with_value("targetKb", target_kb.to_string())
        .with_value("quality", params.quality.to_string()),
        None => BackendNotice::new(
            "compress.warning.targetSizeMissed",
            "warning",
            format!(
                "Could not reach the {target_kb} KB target; produced the best achievable result instead."
            ),
        )
        .with_value("targetKb", target_kb.to_string()),
    };
    response.notices.insert(0, notice);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_round_probes_the_upper_quality_bound() {
        assert_eq!(next_quality(0, i32::from(MIN_SEARCH_QUALITY), 80), 80);
    }

    #[test]
    fn later_rounds_bisect_the_quality_range() {
        assert_eq!(next_quality(1, 15, 80), (15 + 80) / 2);
        assert_eq!(next_quality(2, 15, 47), (15 + 47) / 2);
    }

    #[test]
    fn quality_never_drops_below_the_search_floor() {
        // Degenerate bounds (lo > hi) still yield a usable in-range quality.
        let quality = next_quality(2, 90, 80);
        assert!(quality >= MIN_SEARCH_QUALITY);
        assert!(quality <= 100);
    }

    #[test]
    fn a_fit_raises_the_floor_and_a_miss_lowers_the_ceiling() {
        assert_eq!(update_quality_range(15, 80, 50, true), (51, 80));
        assert_eq!(update_quality_range(15, 80, 50, false), (15, 49));
    }

    #[test]
    fn edge_shrink_compounds_with_a_floor() {
        assert_eq!(shrink_search_edge(1600), 1200);
        assert_eq!(shrink_search_edge(1200), 900);
        // Below the floor the edge clamps instead of undershooting.
        assert_eq!(shrink_search_edge(500), MIN_SEARCH_EDGE);
    }

    #[test]
    fn bisection_converges_to_the_highest_fitting_quality() {
        // Simulate the loop's range arithmetic against a synthetic "fits"
        // predicate: quality 62 fits, anything higher does not.
        let fits = |quality: i32| quality <= 62;
        let mut lo = i32::from(MIN_SEARCH_QUALITY);
        let mut hi = 80;
        let mut best = None;
        for attempts in 0..MAX_ATTEMPTS {
            if lo > hi {
                break;
            }
            let quality = i32::from(next_quality(attempts, lo, hi));
            let (next_lo, next_hi) = update_quality_range(lo, hi, quality, fits(quality));
            if fits(quality) {
                best = Some(quality);
            }
            lo = next_lo;
            hi = next_hi;
        }
        assert_eq!(best, Some(62));
    }

    #[test]
    fn nothing_fitting_keeps_the_range_falling_until_the_floor() {
        let mut lo = i32::from(MIN_SEARCH_QUALITY);
        let mut hi = 80;
        let mut edge = 1600u16;
        let mut shrinks = 0;
        for attempts in 0..MAX_ATTEMPTS {
            if lo > hi {
                if edge <= MIN_SEARCH_EDGE {
                    break;
                }
                edge = shrink_search_edge(edge);
                shrinks += 1;
                lo = i32::from(MIN_SEARCH_QUALITY);
                hi = 80;
            }
            let quality = i32::from(next_quality(attempts, lo, hi));
            let (next_lo, next_hi) = update_quality_range(lo, hi, quality, false);
            lo = next_lo;
            hi = next_hi;
        }
        assert!(
            shrinks >= 1,
            "edge must shrink once the quality range fails"
        );
        assert!(edge >= MIN_SEARCH_EDGE);
    }

    #[test]
    fn fast_floor_check_shrinks_infeasible_edge_after_two_probes() {
        // An edge whose Q100 is 5× the budget and Q15 still misses must
        // collapse after probing Q100 and Q15 (2 probes, not 7 bisections).
        let target = 100_000u64;
        let constant = 5_000u64;
        let mut lo = i32::from(MIN_SEARCH_QUALITY);
        let mut hi = i32::from(MAX_SEARCH_QUALITY);
        let mut state = EdgeSearchState::default();

        // Attempt 0: Q100 misses badly (500 KB > 3× budget).
        let q0 = choose_next_quality(0, lo, hi, target, constant, 1600, &state, None);
        assert_eq!(q0, MAX_SEARCH_QUALITY);
        state.record(q0, 500_000, false);
        (lo, hi) = update_quality_range(lo, hi, i32::from(q0), false);

        // Attempt 1: jumps straight to MIN_SEARCH_QUALITY (15).
        let q1 = choose_next_quality(1, lo, hi, target, constant, 1600, &state, None);
        assert_eq!(q1, MIN_SEARCH_QUALITY);
        state.record(q1, 140_000, false);
        (lo, hi) = update_quality_range(lo, hi, i32::from(q1), false);
        assert!(
            lo > hi,
            "infeasible edge must collapse immediately after Q15 miss"
        );
    }

    #[test]
    fn guarded_interpolation_converges_to_exact_optimum_fast() {
        // Convex JPEG-like curve: image bytes ~ (0.08 + 0.92 * (q/100)^2.5) * 1 MB.
        let constant = 5_000u64;
        let size_at = |q: u8, edge: u16| -> u64 {
            let area = (f64::from(edge) / 1600.0).powi(2);
            let q_factor = 0.08 + 0.92 * (f64::from(q) / 100.0).powf(2.5);
            constant + (1_000_000.0 * area * q_factor).round() as u64
        };
        let target = 200_000u64;
        let expected_best = (MIN_SEARCH_QUALITY..=MAX_SEARCH_QUALITY)
            .rev()
            .find(|&q| size_at(q, 1600) <= target)
            .unwrap();

        let mut lo = i32::from(MIN_SEARCH_QUALITY);
        let mut hi = i32::from(MAX_SEARCH_QUALITY);
        let mut state = EdgeSearchState::default();
        let mut best_q = None;
        let mut attempts = 0usize;
        while attempts < MAX_ATTEMPTS && lo <= hi {
            let q = choose_next_quality(attempts, lo, hi, target, constant, 1600, &state, None);
            attempts += 1;
            let est = size_at(q, 1600);
            let fits = est <= target;
            if fits {
                best_q = Some(q);
            }
            state.record(q, est, fits);
            (lo, hi) = update_quality_range(lo, hi, i32::from(q), fits);
        }
        assert_eq!(best_q, Some(expected_best));
        assert!(
            attempts <= 6,
            "guarded interpolation should converge in <= 6 probes, took {attempts}"
        );
    }

    #[test]
    fn cross_edge_area_ratio_probes_floor_first_when_still_infeasible() {
        // Previous edge 1600 had 400 KB at Q15; shrinking to 1200 scales area
        // by (1200/1600)^2 = 0.5625 → ~225 KB, still far above a 100 KB target.
        let prev = PrevEdgeSample {
            edge: 1600,
            floor_image_bytes: 400_000,
            top_image_bytes: Some(1_000_000),
        };
        let state = EdgeSearchState::default();
        let q = choose_next_quality(
            2,
            i32::from(MIN_SEARCH_QUALITY),
            i32::from(MAX_SEARCH_QUALITY),
            100_000,
            5_000,
            1200,
            &state,
            Some(prev),
        );
        assert_eq!(
            q, MIN_SEARCH_QUALITY,
            "shrunk edge predicted over budget at Q15 must probe Q15 first"
        );
    }

    #[test]
    fn counting_writer_baseline_matches_vec_serialization() {
        let bytes = crate::testutil::jpeg_page_pdf_bytes(320, 240, 85);
        let mut doc_a = Document::load_mem(&bytes).unwrap();
        let mut doc_b = doc_a.clone();
        doc_a.prune_objects();
        doc_b.prune_objects();

        let mut vec_out = Vec::new();
        doc_a.save_modern(&mut vec_out).unwrap();

        let mut counter = CountingWriter::sink();
        doc_b.save_modern(&mut counter).unwrap();

        assert_eq!(counter.bytes_written(), vec_out.len() as u64);
    }
}
