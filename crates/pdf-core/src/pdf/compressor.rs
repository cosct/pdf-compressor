//! Object-level PDF compression orchestration — the document walk, batch
//! scheduling, stream compression, and metadata removal. Per-image codec
//! logic lives in `encode.rs`, target-size search state in `search.rs`, and
//! the shared worker pool in `workers.rs`.
//! 对象级 PDF 压缩编排 — 文档遍历、批量调度、流压缩与元数据移除。
//! 单图编解码逻辑位于 encode.rs，目标大小搜索状态位于 search.rs，
//! 共享线程池位于 workers.rs。

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::Instant,
};

use lopdf::{Dictionary, Document, Object, ObjectId, Stream};

use super::encode::{optimize_image_stream, pixel_count, ImageOptimization, SkipPolicy};
use super::ensure_not_cancelled;
use super::optional_integer;
use super::settings::CompressionSettings;
use super::validate_input_path;
use super::workers::{
    run_worker_pool, run_worker_pool_with_state, PoolConfig, CHANNEL_BUFFER_MULTIPLIER,
};
use super::CountingWriter;
use crate::{
    error::AppError,
    models::{BackendNotice, CompressionResponse, ProgressUpdate},
};

/// Progress range: object scan phase.
const OBJECT_SCAN_PROGRESS_START: f32 = 15.0;
const OBJECT_SCAN_PROGRESS_END: f32 = 38.0;

/// Progress range: image optimization phase.
const IMAGE_OPTIMIZATION_PROGRESS_END: f32 = 88.0;

/// Maximum number of worker threads for parallel image recompression.
/// Capped to avoid excessive memory consumption from concurrent large-image decodes.
const MAX_IMAGE_WORKERS: usize = if cfg!(target_os = "android") { 1 } else { 8 };

/// Minimum image objects before enabling parallel processing.
/// Below this count, thread pool overhead outweighs the gains.
const MIN_PARALLEL_IMAGE_OBJECTS: usize = 3;

/// Non-image streams shorter than this are too small for compression to help.
/// Lowered from 128 to 64 bytes — deflate can still win on repetitive short streams.
const MIN_COMPRESSIBLE_STREAM_BYTES: usize = 64;

/// Inputs above this size are rejected: the whole document is loaded into
/// memory, so a hard ceiling protects against OOM on multi-gigabyte files.
/// Public so the CLI can bound its stdin read *before* buffering an
/// oversized stream (the friendly pre-check, not an after-the-fact abort).
pub const MAX_INPUT_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2 GiB

/// Maximum number of per-image skip notices included in the response.
/// Additional skips are counted but not individually reported.
const MAX_IMAGE_SKIP_NOTICES: usize = 6;

/// Guard against OOM on oversized inputs. Shared by analyze and compress.
/// Carries its own error code (`error.inputTooLarge`) with humanized sizes so
/// the UI can explain the ceiling before a run starts, not after an abort.
pub(crate) fn ensure_input_size_supported(size_bytes: u64) -> Result<(), AppError> {
    if size_bytes > MAX_INPUT_BYTES {
        return Err(AppError::InputTooLarge {
            size_bytes,
            limit_bytes: MAX_INPUT_BYTES,
        });
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Internal types
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub(crate) struct CompressionStats {
    pub(crate) images_recompressed: usize,
    pub(crate) images_skipped: usize,
    pub(crate) images_deduplicated: usize,
    /// Non-image streams merged into a canonical object (content streams,
    /// font programs, form XObjects).
    pub(crate) streams_deduplicated: usize,
    /// `/Font` and `/XObject` resource entries removed because no content
    /// stream in the owning tree referenced them.
    pub(crate) resources_removed: usize,
    /// Embedded Type0/CIDFontType2 fonts shrunk to their used glyphs.
    pub(crate) fonts_subsetted: usize,
    /// Font program bytes shed by subsetting.
    pub(crate) font_bytes_saved: u64,
    /// Recompressed images whose rebuilt stream carries CCITT Group 4.
    pub(crate) images_bilevel_encoded: usize,
    pub(crate) streams_compressed: usize,
    pub(crate) metadata_removed: bool,
    /// The input carried `/Encrypt` but lopdf unlocked it with the empty user
    /// password (owner-password-only restrictions); the output is plain.
    pub(crate) decrypted_with_empty_password: bool,
    pub(crate) notices: Vec<BackendNotice>,
    pub(crate) image_skip_notices: usize,
    pub(crate) suppressed_skip_notices: usize,
}

#[derive(Debug)]
pub(super) struct ImageTask {
    pub(super) object_id: ObjectId,
    pub(super) stream: Stream,
    /// Soft-mask stream referenced by `/SMask`, moved out of the document on
    /// the main thread (workers have no document access) as
    /// `(original object id, stream)`. `None` when absent.
    pub(super) smask: Option<(ObjectId, Stream)>,
    /// Resolved color-space context (ICC/Indexed/aliases); `None` means the
    /// stream dictionary alone describes the pixels.
    pub(super) color_space: Option<super::colorspace::ImageColorSpaceInfo>,
    /// `/JBIG2Globals` segment bytes for JBIG2 images; `None` otherwise.
    /// Shared per source object — hundreds of images referencing one globals
    /// stream must not each carry their own copy.
    pub(super) jbig2_globals: Option<Arc<Vec<u8>>>,
    /// Cached stream byte length — avoids re-reading during scheduling.
    stream_size: usize,
}

#[derive(Debug)]
struct ImageTaskOutcome {
    object_id: ObjectId,
    result: Result<ImageOptimization, AppError>,
    /// Originals returned by the worker so the main thread can restore them
    /// untouched when the outcome is a skip.
    stream: Stream,
    smask: Option<(ObjectId, Stream)>,
}

#[derive(Clone, Copy)]
struct CompressionRuntime<'a> {
    cancel_flag: &'a Arc<AtomicBool>,
    task_id: &'a str,
}

// ---------------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------------

/// Compress a PDF file according to the given settings, reporting progress via
/// the provided callback. Returns detailed statistics on what was optimized.
///
/// Encrypted inputs: owner-password-only files unlock automatically (the
/// output is plain, reported via a notice); files that need an open password
/// fail with `AppError::PasswordRequired` (no password given) or
/// `AppError::WrongPassword`; DRM-encrypted files fail with
/// `AppError::Encrypted`. An optimization that would not beat the original
/// writes nothing and reports it.
/// 按设置压缩 PDF 并回报进度与统计；加密文档矩阵与“不写更大输出”语义见上。
pub fn compress_pdf_with_progress<P, F>(
    path: P,
    password: Option<&str>,
    settings: CompressionSettings,
    cancel_flag: Arc<AtomicBool>,
    mut report_progress: F,
) -> Result<CompressionResponse, AppError>
where
    P: AsRef<Path>,
    F: FnMut(ProgressUpdate),
{
    let started_at = Instant::now();
    let path_ref = path.as_ref();
    let task_id = path_ref.to_string_lossy();
    ensure_not_cancelled(&cancel_flag, &task_id)?;
    report_progress(ProgressUpdate::new("compressing", 5.0));

    // --- Validate input & read file metadata ---
    let input_path = validate_input_path(path_ref)?;
    let original_size_bytes = fs::metadata(&input_path)?.len();
    ensure_input_size_supported(original_size_bytes)?;
    let output_path = build_output_path(&input_path, &settings)?;
    // A failed or cancelled run must not leave the empty placeholder the
    // name claim created behind (it would steal the name from the retry).
    let _claim_guard = OutputClaimGuard(output_path.clone());

    let run = compress_document(
        DocumentSource::File {
            input_path: &input_path,
            original_size_bytes,
        },
        OutputSink::File {
            output_path: &output_path,
        },
        password,
        settings,
        &cancel_flag,
        &task_id,
        started_at,
        &mut report_progress,
    )?;

    report_progress(
        ProgressUpdate::new("done", 100.0).with_message(BackendNotice::new(
            "compress.progress.done",
            "success",
            "Compression finished.",
        )),
    );

    Ok(run.response)
}

/// Outcome of a bytes-pipeline compression: the bytes to hand downstream
/// plus the standard response (with `output_path` set to `"<stdout>"`).
#[derive(Debug)]
pub struct BytesCompressionOutcome {
    /// The compressed PDF when it beat the input; the original bytes
    /// otherwise — a pipe must not run dry just because compression could
    /// not improve the file (`response.output_was_smaller` says which).
    pub bytes: Vec<u8>,
    pub response: CompressionResponse,
}

/// In-memory pipeline twin of [`compress_pdf_with_progress`]: bytes in,
/// bytes out, no filesystem. The CLI's stdin/stdout mode runs on this; the
/// "never write a larger output" rule becomes "pass the original bytes
/// through" so downstream pipe stages always receive a valid PDF. Encrypted
/// inputs, cancellation, and progress reporting follow the file path's
/// semantics exactly.
///
/// Takes the input by value so the passthrough can return the caller's
/// buffer instead of copying it (peak memory stays at input + serialized
/// instead of a third full copy). Callers that need the original afterwards
/// clone before handing it over.
/// 内存管道版压缩入口 — CLI 的 stdin/stdout 模式；"不写更大输出"在管道里
/// 语义化为"直通原始字节"；按值收输入以便直通时零拷贝归还。
pub fn compress_pdf_bytes_with_progress<F>(
    input: Vec<u8>,
    password: Option<&str>,
    settings: CompressionSettings,
    cancel_flag: Arc<AtomicBool>,
    mut report_progress: F,
) -> Result<BytesCompressionOutcome, AppError>
where
    F: FnMut(ProgressUpdate),
{
    const PIPE_TASK_ID: &str = "<stdin>";

    let run = compress_document(
        DocumentSource::Bytes(input),
        OutputSink::Pipe,
        password,
        settings,
        &cancel_flag,
        PIPE_TASK_ID,
        Instant::now(),
        &mut report_progress,
    )?;

    report_progress(
        ProgressUpdate::new("done", 100.0).with_message(BackendNotice::new(
            "compress.progress.done",
            "success",
            "Compression finished.",
        )),
    );

    Ok(BytesCompressionOutcome {
        bytes: run.bytes.expect("the pipe sink always yields bytes"),
        response: run.response,
    })
}

// ---------------------------------------------------------------------------
// Shared pipeline core (0.9.0 dual-entry merge)
// ---------------------------------------------------------------------------

/// Where the input document comes from. Both sources share the load →
/// optimize → serialize pipeline; only the loading call and the size
/// pre-check differ. The bytes variant owns its buffer so the pipe's
/// passthrough can hand it back without a copy.
enum DocumentSource<'a> {
    File {
        input_path: &'a Path,
        original_size_bytes: u64,
    },
    Bytes(Vec<u8>),
}

/// Where the optimized document goes. The sink owns every behavioral
/// difference between the two public entries: the file path writes (and
/// removes non-improving outputs), the pipe hands bytes back with the
/// passthrough rule.
enum OutputSink<'a> {
    File { output_path: &'a Path },
    Pipe,
}

/// Unified result of one compression run: the standard response plus, in
/// pipe mode, the payload bytes destined for stdout.
struct CompressionRunOutput {
    response: CompressionResponse,
    bytes: Option<Vec<u8>>,
}

/// The single load/optimize/serialize pipeline behind both public entries
/// (`compress_pdf_with_progress` and its bytes twin): password and encrypted
/// input classification, the optimization pass, progress orchestration, and
/// sink-specific materialization. The file entry keeps its path validation,
/// size probe, output-name claim, and claim guard in its thin wrapper — they
/// must run before any document work starts.
#[allow(clippy::too_many_arguments)]
fn compress_document<F>(
    source: DocumentSource<'_>,
    sink: OutputSink<'_>,
    password: Option<&str>,
    settings: CompressionSettings,
    cancel_flag: &Arc<AtomicBool>,
    task_id: &str,
    started_at: Instant,
    report_progress: &mut F,
) -> Result<CompressionRunOutput, AppError>
where
    F: FnMut(ProgressUpdate),
{
    ensure_not_cancelled(cancel_flag, task_id)?;
    report_progress(ProgressUpdate::new("compressing", 5.0));

    // --- Load the document (same password/encryption taxonomy) ---
    ensure_not_cancelled(cancel_flag, task_id)?;
    let password_attempted = password.is_some_and(|value| !value.is_empty());
    let (mut document, original_size_bytes, passthrough_input) = match source {
        DocumentSource::File {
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
        DocumentSource::Bytes(bytes) => {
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

    // --- Resolve the percent-based size cap against this document ---
    // The unified preset semantics (0.9.0): the cap is a percentage of the
    // document's own largest image edge, so big scans keep more pixels and
    // small images stay untouched. Documents without readable image
    // dimensions fall back to the default reference edge.
    let mut settings = settings;
    settings.resolve_max_image_size_px(document_max_image_edge(&document));

    report_progress(ProgressUpdate::new(
        "compressing",
        OBJECT_SCAN_PROGRESS_START,
    ));

    // --- Core optimization pass ---
    optimize_document(
        &mut document,
        &settings,
        cancel_flag,
        &mut stats,
        report_progress,
        task_id,
    )?;

    report_progress(ProgressUpdate::new("writing", 92.0));
    ensure_not_cancelled(cancel_flag, task_id)?;

    // --- Materialize through the sink ---
    let run = match sink {
        OutputSink::File { output_path } => CompressionRunOutput {
            response: save_and_build_response(
                &mut document,
                output_path,
                original_size_bytes,
                started_at,
                &settings,
                &mut stats,
                cancel_flag,
                task_id,
            )?,
            bytes: None,
        },
        OutputSink::Pipe => {
            // --- Never hand downstream a result that did not improve the input ---
            // The file path writes nothing; a pipe passes the original bytes
            // through instead, so the receiving stage always gets a valid PDF.
            let (serialized, mut response) = serialize_and_count(
                &mut document,
                original_size_bytes,
                started_at,
                &settings,
                &mut stats,
                true,
            )?;
            ensure_not_cancelled(cancel_flag, task_id)?;
            response.output_path = "<stdout>".to_string();
            if serialized.len() as u64 >= original_size_bytes {
                response.notices.insert(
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
                CompressionRunOutput {
                    response,
                    bytes: passthrough_input,
                }
            } else {
                let saved_bytes = original_size_bytes - serialized.len() as u64;
                response.saved_bytes = saved_bytes as f64;
                response.savings_percent =
                    (saved_bytes as f32 / original_size_bytes as f32) * 100.0;
                response.output_was_smaller = true;
                CompressionRunOutput {
                    response,
                    bytes: Some(serialized),
                }
            }
        }
    };

    Ok(run)
}

/// Serialize the optimized document, compute result metrics, and assemble the
/// response with the standard notices. Shared by the single-pass compressor
/// and the target-size search materialization.
#[allow(clippy::too_many_arguments)]
pub(crate) fn save_and_build_response(
    document: &mut Document,
    output_path: &Path,
    original_size_bytes: u64,
    started_at: Instant,
    settings: &CompressionSettings,
    stats: &mut CompressionStats,
    cancel_flag: &Arc<AtomicBool>,
    task_id: &str,
) -> Result<CompressionResponse, AppError> {
    save_and_build_response_with_renumber(
        document,
        output_path,
        original_size_bytes,
        started_at,
        settings,
        stats,
        true,
        cancel_flag,
        task_id,
    )
}

/// `renumber_objects` must be `false` for intermediate target-size probe
/// rounds: renumbering invalidates the object ids the search entries still
/// hold, so a later round (or the best-round restore) would insert streams at
/// stale ids. Only the final, kept write renumbers.
#[allow(clippy::too_many_arguments)]
pub(crate) fn save_and_build_response_with_renumber(
    document: &mut Document,
    output_path: &Path,
    original_size_bytes: u64,
    started_at: Instant,
    settings: &CompressionSettings,
    stats: &mut CompressionStats,
    renumber_objects: bool,
    cancel_flag: &Arc<AtomicBool>,
    task_id: &str,
) -> Result<CompressionResponse, AppError> {
    // Serialization can take a while on large documents — a cancellation
    // that lands during it must not still write the output and report
    // success. Streaming directly into a same-directory temp file avoids
    // holding a full serialized `Vec<u8>` copy in memory alongside the
    // document; non-improving or cancelled runs drop the temp without
    // committing.
    ensure_not_cancelled(cancel_flag, task_id)?;
    document.prune_objects();
    if renumber_objects {
        document.renumber_objects();
    }

    let (compressed_size_bytes, committed) = crate::atomic_file::write_stream_checked(
        output_path,
        |writer| {
            let mut counter = CountingWriter::new(writer);
            document
                .save_modern(&mut counter)
                .map_err(|e| AppError::PdfBuild(format!("Failed to save optimized PDF: {e}")))?;
            Ok(counter.bytes_written())
        },
        |&compressed_size_bytes| {
            ensure_not_cancelled(cancel_flag, task_id)?;
            Ok(original_size_bytes == 0 || compressed_size_bytes < original_size_bytes)
        },
    )?;

    let mut counters = build_compression_response(
        original_size_bytes,
        compressed_size_bytes,
        started_at,
        settings,
        stats,
    );

    if !committed {
        // Remove the 0-byte claim placeholder (or any earlier output) so a
        // non-improving run leaves nothing behind.
        let _ = fs::remove_file(output_path);
        counters.notices.insert(
            0,
            BackendNotice::new(
                "compress.warning.outputNotSmaller",
                "warning",
                format!(
                    "Optimization could not beat the original {original_size_bytes} bytes \
                     (best result: {compressed_size_bytes} bytes); nothing was written."
                ),
            )
            .with_value("originalBytes", original_size_bytes.to_string())
            .with_value("bestBytes", compressed_size_bytes.to_string()),
        );
        return Ok(counters);
    }

    let saved_bytes = original_size_bytes.saturating_sub(compressed_size_bytes);
    let savings_percent = if original_size_bytes == 0 {
        0.0
    } else {
        (saved_bytes as f32 / original_size_bytes as f32) * 100.0
    };

    Ok(CompressionResponse {
        output_path: output_path.to_string_lossy().to_string(),
        saved_bytes: saved_bytes as f64,
        savings_percent,
        output_was_smaller: true,
        ..counters
    })
}

/// Write `bytes` to `output_path` through a same-directory temp file,
/// fsync, and an atomic rename — the discipline the quick-profile writer
/// already established. A mid-write ENOSPC/EIO/kill can never leave a
/// truncated file under the final name: the claim placeholder is replaced
/// only by a fully synced result, and a failed attempt cleans its temp.
#[cfg(test)]
fn write_output_atomically(output_path: &Path, bytes: &[u8]) -> Result<(), AppError> {
    crate::atomic_file::write(output_path, bytes)
}

/// Estimate the serialized PDF byte length from the sum of all stream payloads
/// plus a modest per-object dictionary/xref framing allowance, avoiding repeated
/// `Vec` doublings in pipe mode.
fn estimate_serialized_capacity(document: &Document) -> usize {
    let stream_bytes: usize = document
        .objects
        .values()
        .filter_map(|object| match object {
            Object::Stream(stream) => Some(stream.content.len()),
            _ => None,
        })
        .fold(0usize, usize::saturating_add);
    let framing = document
        .objects
        .len()
        .saturating_mul(128)
        .saturating_add(4096);
    stream_bytes.saturating_add(framing)
}

/// Serialize the optimized document and assemble the notice stack and
/// counter skeleton shared by both write paths (file output and the bytes
/// pipeline), so their reports stay identical.
/// 序列化优化后的文档并组装两条写出路径共享的通知与计数骨架。
#[allow(clippy::too_many_arguments)]
pub(crate) fn serialize_and_count(
    document: &mut Document,
    original_size_bytes: u64,
    started_at: Instant,
    settings: &CompressionSettings,
    stats: &mut CompressionStats,
    renumber_objects: bool,
) -> Result<(Vec<u8>, CompressionResponse), AppError> {
    // --- Cleanup & serialize in memory ---
    document.prune_objects();
    if renumber_objects {
        document.renumber_objects();
    }

    let mut serialized = Vec::with_capacity(estimate_serialized_capacity(document));
    document
        .save_modern(&mut serialized)
        .map_err(|e| AppError::PdfBuild(format!("Failed to save optimized PDF: {e}")))?;
    let compressed_size_bytes = serialized.len() as u64;
    let counters = build_compression_response(
        original_size_bytes,
        compressed_size_bytes,
        started_at,
        settings,
        stats,
    );

    Ok((serialized, counters))
}

/// Measure the exact serialized byte size of `document` without allocating a
/// backing `Vec<u8>` (used by intermediate target-size verification rounds in
/// file mode).
pub(crate) fn count_serialized_and_build_response(
    document: &mut Document,
    original_size_bytes: u64,
    started_at: Instant,
    settings: &CompressionSettings,
    stats: &mut CompressionStats,
    renumber_objects: bool,
) -> Result<CompressionResponse, AppError> {
    document.prune_objects();
    if renumber_objects {
        document.renumber_objects();
    }

    let mut counter = CountingWriter::sink();
    document
        .save_modern(&mut counter)
        .map_err(|e| AppError::PdfBuild(format!("Failed to save optimized PDF: {e}")))?;
    let compressed_size_bytes = counter.bytes_written();

    Ok(build_compression_response(
        original_size_bytes,
        compressed_size_bytes,
        started_at,
        settings,
        stats,
    ))
}

/// Assemble the standard notice stack and counter skeleton from `stats`.
fn build_compression_response(
    original_size_bytes: u64,
    compressed_size_bytes: u64,
    started_at: Instant,
    settings: &CompressionSettings,
    stats: &mut CompressionStats,
) -> CompressionResponse {
    // --- Build result notices ---
    stats.notices.insert(
        0,
        BackendNotice::new(
            "compress.note.appliedProfile",
            "neutral",
            format!(
                "Applied the '{}' profile with JPEG quality {} and max image edge {} px.",
                settings.preset.as_label(),
                settings.image_quality,
                settings.max_image_size_px
            ),
        )
        .with_value("preset", settings.preset.as_label())
        .with_value("quality", settings.image_quality.to_string())
        .with_value("maxImageSizePx", settings.max_image_size_px.to_string()),
    );
    stats.notices.push(BackendNotice::new(
        "compress.note.safeRewrite",
        "neutral",
        "The optimizer preserves text and vector instructions when a rewrite is not safe.",
    ));
    if stats.decrypted_with_empty_password {
        stats.notices.push(BackendNotice::new(
            "compress.note.decryptedInput",
            "neutral",
            "The input used owner-password encryption and was read with the empty user \
             password; the output is written unencrypted.",
        ));
    }
    if stats.suppressed_skip_notices > 0 {
        stats.notices.push(
            BackendNotice::new(
                "compress.note.imageSkipSummary",
                "neutral",
                format!(
                    "Suppressed {} additional image skip notices to keep the report concise.",
                    stats.suppressed_skip_notices
                ),
            )
            .with_value("count", stats.suppressed_skip_notices.to_string()),
        );
    }
    if stats.images_deduplicated > 0 {
        stats.notices.push(
            BackendNotice::new(
                "compress.note.imageDedupe",
                "neutral",
                format!(
                    "Merged {} duplicate image objects into shared references.",
                    stats.images_deduplicated
                ),
            )
            .with_value("count", stats.images_deduplicated.to_string()),
        );
    }
    if stats.images_bilevel_encoded > 0 {
        stats.notices.push(
            BackendNotice::new(
                "compress.note.bilevelEncoded",
                "neutral",
                format!(
                    "Re-encoded {} near-black-and-white image(s) as lossless CCITT Group 4.",
                    stats.images_bilevel_encoded
                ),
            )
            .with_value("count", stats.images_bilevel_encoded.to_string()),
        );
    }
    if stats.streams_deduplicated > 0 {
        stats.notices.push(
            BackendNotice::new(
                "compress.note.streamDedupe",
                "neutral",
                format!(
                    "Merged {} duplicate non-image stream object(s) (content, fonts, forms) into shared references.",
                    stats.streams_deduplicated
                ),
            )
            .with_value("count", stats.streams_deduplicated.to_string()),
        );
    }
    if stats.resources_removed > 0 {
        stats.notices.push(
            BackendNotice::new(
                "compress.note.resourcesCleaned",
                "neutral",
                format!(
                    "Removed {} unused font/XObject resource entr{} left behind by earlier edits.",
                    stats.resources_removed,
                    if stats.resources_removed == 1 {
                        "y"
                    } else {
                        "ies"
                    }
                ),
            )
            .with_value("count", stats.resources_removed.to_string()),
        );
    }
    if stats.fonts_subsetted > 0 {
        let saved_kb = (stats.font_bytes_saved as f64 / 1024.0).round() as u64;
        stats.notices.push(
            BackendNotice::new(
                "compress.note.fontsSubsetted",
                "neutral",
                format!(
                    "Subset {} embedded font(s) to their used glyphs, shedding {saved_kb} KB of font data.",
                    stats.fonts_subsetted
                ),
            )
            .with_value("count", stats.fonts_subsetted.to_string())
            .with_value("savedKb", saved_kb.to_string()),
        );
    }
    if !stats.metadata_removed {
        stats.notices.push(BackendNotice::new(
            "compress.note.metadataKept",
            "neutral",
            "Document metadata stayed in place because metadata cleanup was disabled or unavailable.",
        ));
    }

    let elapsed_ms = started_at.elapsed().as_millis().min(u32::MAX as u128) as u32;
    CompressionResponse {
        output_path: String::new(),
        original_size_bytes: original_size_bytes as f64,
        compressed_size_bytes: compressed_size_bytes as f64,
        saved_bytes: 0.0,
        savings_percent: 0.0,
        elapsed_ms,
        images_recompressed: stats.images_recompressed as u32,
        images_skipped: stats.images_skipped as u32,
        images_deduplicated: stats.images_deduplicated as u32,
        streams_compressed: stats.streams_compressed as u32,
        metadata_removed: stats.metadata_removed,
        output_was_smaller: false,
        notices: std::mem::take(&mut stats.notices),
    }
}

// ---------------------------------------------------------------------------
// Document-level optimization
// ---------------------------------------------------------------------------

/// Walk every object in the document exactly once:
/// - Collect image stream IDs for batch optimization.
/// - Collect eligible non-image streams for parallel compression.
/// - Optionally strip metadata.
fn optimize_document<F>(
    document: &mut Document,
    settings: &CompressionSettings,
    cancel_flag: &Arc<AtomicBool>,
    stats: &mut CompressionStats,
    report_progress: &mut F,
    task_id: &str,
) -> Result<(), AppError>
where
    F: FnMut(ProgressUpdate),
{
    let runtime = CompressionRuntime {
        cancel_flag,
        task_id,
    };

    let preparation = prepare_document(
        document,
        settings,
        runtime.cancel_flag,
        stats,
        report_progress,
        runtime.task_id,
    )?;

    // --- Batch image optimization (possibly parallel) ---
    if settings.optimize_images && !preparation.image_object_ids.is_empty() {
        let mut image_phase_percent = OBJECT_SCAN_PROGRESS_END;
        optimize_image_streams(
            document,
            &preparation,
            settings,
            runtime,
            stats,
            report_progress,
            &mut image_phase_percent,
        )?;
    } else {
        report_progress(ProgressUpdate::new(
            "compressing",
            IMAGE_OPTIMIZATION_PROGRESS_END,
        ));
    }

    Ok(())
}

/// Scan output: which objects are images, and which soft masks are shared.
pub(crate) struct DocumentPreparation {
    pub image_object_ids: Vec<ObjectId>,
    pub shared_smask_ids: HashSet<ObjectId>,
    /// Document-level color-space context per image (ICC channel counts,
    /// indexed palettes, resolved name aliases).
    pub color_space_by_image: HashMap<ObjectId, super::colorspace::ImageColorSpaceInfo>,
    /// `/JBIG2Globals` segment bytes per image (shared symbol dictionaries).
    pub jbig2_globals_by_image: HashMap<ObjectId, Arc<Vec<u8>>>,
}

/// Shared preparation pass used by both compression entry points: lossless
/// image dedup, soft-mask bookkeeping, stream classification, parallel
/// compression of eligible non-image streams, and metadata removal. Image
/// optimization itself is left to the caller — the target-size search runs it
/// as probe rounds instead of once.
pub(crate) fn prepare_document<F>(
    document: &mut Document,
    settings: &CompressionSettings,
    cancel_flag: &Arc<AtomicBool>,
    stats: &mut CompressionStats,
    report_progress: &mut F,
    task_id: &str,
) -> Result<DocumentPreparation, AppError>
where
    F: FnMut(ProgressUpdate),
{
    // --- Lossless pass: merge fully identical stream objects (images, content
    // streams, font programs, form XObjects) and rewrite incoming references ---
    let (images_merged, streams_merged) = dedupe_identical_streams(document);
    stats.images_deduplicated = images_merged as usize;
    stats.streams_deduplicated = streams_merged as usize;

    // --- Lossless pass: drop /Font and /XObject resource entries no content
    // stream references (conservative — unsafe-looking pages keep everything).
    // When font subsetting is enabled and the document has at least one Type0
    // candidate, retain the decoded page content trees so the subsetter reuses
    // them immediately without decompressing/parsing every page a second time.
    #[cfg(feature = "subset-fonts")]
    let capture_page_contents =
        settings.subset_fonts && super::fonts::has_subsettable_candidates(document);
    #[cfg(not(feature = "subset-fonts"))]
    let capture_page_contents = false;

    let (resources_removed, cached_page_contents) =
        super::resources::remove_unused_resources_with_content_cache(
            document,
            capture_page_contents,
        );
    stats.resources_removed = resources_removed;

    // --- Optional pass: shrink embedded CID TrueType/CFF fonts to used glyphs ---
    if settings.subset_fonts {
        #[cfg(feature = "subset-fonts")]
        {
            let outcome = super::fonts::subset_embedded_fonts(
                document,
                cached_page_contents,
                cancel_flag,
                task_id,
            )?;
            stats.fonts_subsetted += outcome.fonts_subsetted;
            stats.font_bytes_saved += outcome.bytes_saved;
        }
        // Without the `subset-fonts` feature the flag is accepted but inert;
        // the build simply does not contain the subsetting engine.
        #[cfg(not(feature = "subset-fonts"))]
        let _ = (cached_page_contents, cancel_flag, task_id);
    } else {
        drop(cached_page_contents);
    }

    // Soft-mask streams carry Subtype /Image too — collect the ids referenced
    // as /SMask so the scan treats them as alpha auxiliaries of their parent
    // image instead of standalone optimization targets. Any mask with more than
    // one incoming reference anywhere in the document (e.g. shared by multiple
    // images OR also drawn directly as a page/form XObject) must stay in the
    // document (cloned for the task instead of moved) so every non-SMask
    // consumer keeps a valid target after the parent image gets a rebuilt mask.
    let mut smask_object_ids: HashSet<ObjectId> = HashSet::new();
    for object in document.objects.values() {
        let Object::Stream(stream) = object else {
            continue;
        };
        if !is_image_stream(stream) {
            continue;
        }
        if let Some(smask_id) = stream
            .dict
            .get(b"SMask")
            .ok()
            .and_then(|entry| entry.as_reference().ok())
        {
            smask_object_ids.insert(smask_id);
        }
    }
    let shared_smask_ids: HashSet<ObjectId> = if smask_object_ids.is_empty() {
        HashSet::new()
    } else {
        let mut incoming_counts: HashMap<ObjectId, usize> =
            HashMap::with_capacity(smask_object_ids.len());
        fn count_target_refs(
            object: &Object,
            targets: &HashSet<ObjectId>,
            counts: &mut HashMap<ObjectId, usize>,
        ) {
            match object {
                Object::Reference(id) => {
                    if targets.contains(id) {
                        *counts.entry(*id).or_default() += 1;
                    }
                }
                Object::Array(items) => {
                    for item in items {
                        count_target_refs(item, targets, counts);
                    }
                }
                Object::Dictionary(dict) => {
                    for (_, value) in dict {
                        count_target_refs(value, targets, counts);
                    }
                }
                Object::Stream(stream) => {
                    for (_, value) in &stream.dict {
                        count_target_refs(value, targets, counts);
                    }
                }
                _ => {}
            }
        }
        for object in document.objects.values() {
            count_target_refs(object, &smask_object_ids, &mut incoming_counts);
        }
        for (_, value) in &document.trailer {
            count_target_refs(value, &smask_object_ids, &mut incoming_counts);
        }
        incoming_counts
            .into_iter()
            .filter_map(|(smask_id, count)| (count > 1).then_some(smask_id))
            .collect()
    };

    let object_ids: Vec<ObjectId> = document.objects.keys().copied().collect();
    let total_objects = object_ids.len().max(1);
    let mut image_object_ids = Vec::new();
    let mut compressible_stream_ids = Vec::new();
    let mut last_reported_percent = OBJECT_SCAN_PROGRESS_START;

    // --- Single-pass scan: classify each object ---
    for (index, object_id) in object_ids.into_iter().enumerate() {
        ensure_not_cancelled(cancel_flag, task_id)?;
        if smask_object_ids.contains(&object_id) {
            report_progress_if_needed(
                report_progress,
                &mut last_reported_percent,
                OBJECT_SCAN_PROGRESS_START,
                OBJECT_SCAN_PROGRESS_END,
                index + 1,
                total_objects,
            );
            continue;
        }
        let Some(object) = document.objects.get_mut(&object_id) else {
            continue;
        };

        let Object::Stream(stream) = object else {
            report_progress_if_needed(
                report_progress,
                &mut last_reported_percent,
                OBJECT_SCAN_PROGRESS_START,
                OBJECT_SCAN_PROGRESS_END,
                index + 1,
                total_objects,
            );
            continue;
        };

        if is_image_stream(stream) {
            if settings.optimize_images {
                image_object_ids.push(object_id);
            }
        } else if settings.compress_streams && stream_is_compressible(stream) {
            compressible_stream_ids.push(object_id);
        }

        report_progress_if_needed(
            report_progress,
            &mut last_reported_percent,
            OBJECT_SCAN_PROGRESS_START,
            OBJECT_SCAN_PROGRESS_END,
            index + 1,
            total_objects,
        );
    }

    // --- Batch compression of eligible non-image streams ---
    // Deflate is CPU-bound; text-heavy PDFs with many uncompressed content
    // streams would otherwise serialize on the scan thread.
    if !compressible_stream_ids.is_empty() {
        stats.streams_compressed +=
            compress_non_image_streams(document, &compressible_stream_ids, cancel_flag, task_id)?;
    }

    // --- Metadata removal ---
    if settings.strip_metadata {
        stats.metadata_removed = remove_metadata(document);
    }

    // --- Color-space & JBIG2 globals context (only needed when images exist) ---
    let mut color_space_by_image = HashMap::new();
    let mut jbig2_globals_by_image: HashMap<ObjectId, Arc<Vec<u8>>> = HashMap::new();
    if !image_object_ids.is_empty() {
        let aliases = super::colorspace::collect_color_space_aliases(document);
        let mut color_space_cache = super::colorspace::ColorSpaceResolveCache::default();
        for &image_id in &image_object_ids {
            let Some(Object::Stream(stream)) = document.objects.get(&image_id) else {
                continue;
            };
            if let Some(info) = super::colorspace::resolve_image_color_space(
                document,
                stream,
                &aliases,
                &mut color_space_cache,
            ) {
                color_space_by_image.insert(image_id, info);
            }
        }

        // --- JBIG2 globals: shared symbol-dictionary segments referenced via
        // `/JBIG2Globals` — decoded once per document while it is intact (the
        // same pre-resolution pattern as the color spaces above). The standard
        // location is `/DecodeParms << /JBIG2Globals N 0 R >>` (spec: filter
        // parameters); the stream-dictionary top level is kept as a fallback
        // for nonstandard producers. Multiple images typically share one
        // globals object, so the bytes decompress once per object. ---
        let mut globals_bytes_by_object: HashMap<ObjectId, Arc<Vec<u8>>> = HashMap::new();
        for &image_id in &image_object_ids {
            let Some(Object::Stream(stream)) = document.objects.get(&image_id) else {
                continue;
            };
            let globals_id = match stream.dict.get(b"DecodeParms") {
                Ok(Object::Dictionary(parms)) => match parms.get(b"JBIG2Globals") {
                    Ok(Object::Reference(globals_id)) => Some(*globals_id),
                    _ => None,
                },
                _ => match stream.dict.get(b"JBIG2Globals") {
                    Ok(Object::Reference(globals_id)) => Some(*globals_id),
                    _ => None,
                },
            };
            let Some(globals_id) = globals_id else {
                continue;
            };
            let bytes = match globals_bytes_by_object.get(&globals_id) {
                Some(cached) => cached.clone(),
                None => {
                    let Some(Object::Stream(globals)) = document.objects.get(&globals_id) else {
                        continue;
                    };
                    match globals.get_plain_content_with_limit(super::MAX_JBIG2_GLOBALS_BYTES) {
                        Ok(bytes) => {
                            let bytes = Arc::new(bytes);
                            globals_bytes_by_object.insert(globals_id, bytes.clone());
                            bytes
                        }
                        Err(_) => continue,
                    }
                }
            };
            // Arc, not a byte copy: one shared globals object fans out to every
            // referencing image without duplicating its bytes per image.
            jbig2_globals_by_image.insert(image_id, bytes);
        }
    }

    Ok(DocumentPreparation {
        image_object_ids,
        shared_smask_ids,
        color_space_by_image,
        jbig2_globals_by_image,
    })
}

// ---------------------------------------------------------------------------
// Lossless image deduplication
// ---------------------------------------------------------------------------

/// Feed an object into a fingerprint hash stream. Dictionaries are walked in
/// sorted key order so two semantically identical dictionaries with different
/// insertion orders hash identically (lopdf stores entries in an IndexMap).
/// References hash by target id: streams referencing the same object stay
/// merge candidates, streams referencing different objects do not.
fn hash_object_into<H: std::hash::Hasher>(hasher: &mut H, object: &Object) {
    match object {
        Object::Null => hasher.write_u8(0),
        Object::Boolean(value) => {
            hasher.write_u8(1);
            hasher.write_u8(u8::from(*value));
        }
        Object::Integer(value) => {
            hasher.write_u8(2);
            hasher.write_i64(*value);
        }
        Object::Real(value) => {
            hasher.write_u8(3);
            hasher.write_u32(value.to_bits());
        }
        Object::Name(value) => {
            hasher.write_u8(4);
            hasher.write(value);
        }
        Object::String(value, _) => {
            hasher.write_u8(5);
            hasher.write(value);
        }
        Object::Array(items) => {
            hasher.write_u8(6);
            hasher.write_usize(items.len());
            for item in items {
                hash_object_into(hasher, item);
            }
        }
        Object::Dictionary(dict) => {
            hasher.write_u8(7);
            hash_dictionary_into(hasher, dict);
        }
        Object::Stream(stream) => {
            // Streams only appear as top-level objects; hash the dict so a
            // full-object fingerprint stays collision-consistent.
            hasher.write_u8(8);
            hash_dictionary_into(hasher, &stream.dict);
            hasher.write(&stream.content);
        }
        Object::Reference((id, _generation)) => {
            hasher.write_u8(9);
            hasher.write_u32(*id);
        }
    }
}

fn hash_dictionary_into<H: std::hash::Hasher>(hasher: &mut H, dict: &Dictionary) {
    let mut entries: Vec<(&Vec<u8>, &Object)> = dict.iter().collect();
    entries.sort_unstable_by_key(|(key, _)| key.as_slice());
    hasher.write_usize(entries.len());
    for (key, value) in entries {
        hasher.write(key);
        hash_object_into(hasher, value);
    }
}

/// Streaming fingerprint of an arbitrary stream: the full dictionary walked
/// canonically, then the content bytes. FxHash processes word-sized chunks
/// (~10 GB/s vs ~1 GB/s for byte-wise FNV). Hash collisions are never merged:
/// the caller verifies full equality before rewriting references.
fn stream_fingerprint(stream: &Stream) -> u64 {
    use rustc_hash::FxHasher;
    use std::hash::Hasher as _;

    let mut hasher = FxHasher::default();
    hasher.write_u8(8);
    hash_dictionary_into(&mut hasher, &stream.dict);
    hasher.write(&stream.content);
    hasher.finish()
}

/// Order-insensitive deep equality. Mirrors `hash_object_into`: dictionaries
/// compare by key→value regardless of insertion order, references by target
/// id. Used as the full verification after a fingerprint hit.
fn objects_equivalent(left: &Object, right: &Object) -> bool {
    match (left, right) {
        (Object::Null, Object::Null) => true,
        (Object::Boolean(a), Object::Boolean(b)) => a == b,
        (Object::Integer(a), Object::Integer(b)) => a == b,
        (Object::Real(a), Object::Real(b)) => a == b,
        (Object::Name(a), Object::Name(b)) => a == b,
        (Object::String(a, _), Object::String(b, _)) => a == b,
        (Object::Array(a), Object::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| objects_equivalent(x, y))
        }
        (Object::Dictionary(a), Object::Dictionary(b)) => dictionaries_equivalent(a, b),
        (Object::Stream(a), Object::Stream(b)) => {
            a.content == b.content && dictionaries_equivalent(&a.dict, &b.dict)
        }
        (Object::Reference(a), Object::Reference(b)) => a == b,
        _ => false,
    }
}

fn dictionaries_equivalent(left: &Dictionary, right: &Dictionary) -> bool {
    left.len() == right.len()
        && left.iter().all(
            |(key, value)| matches!(right.get(key), Ok(other) if objects_equivalent(value, other)),
        )
}

/// Rewrite `Reference(duplicate)` to `Reference(canonical)` inside every
/// object (and the trailer), then delete the duplicate objects outright —
/// unlike the earlier stub approach (an indirect object whose body is a
/// reference), in-edge rewriting leaves only spec-clean objects behind.
fn dedupe_apply_replacements(document: &mut Document, replacements: &HashMap<ObjectId, ObjectId>) {
    fn rewrite_object(object: &mut Object, mapping: &HashMap<ObjectId, ObjectId>) {
        match object {
            Object::Array(items) => {
                for item in items {
                    rewrite_object(item, mapping);
                }
            }
            Object::Dictionary(dict) => {
                for (_key, value) in &mut *dict {
                    rewrite_object(value, mapping);
                }
            }
            Object::Stream(stream) => {
                for (_key, value) in &mut stream.dict {
                    rewrite_object(value, mapping);
                }
            }
            Object::Reference(reference) => {
                if let Some(&canonical) = mapping.get(reference) {
                    *reference = canonical;
                }
            }
            _ => {}
        }
    }

    for object in document.objects.values_mut() {
        rewrite_object(object, replacements);
    }
    for (_key, value) in &mut document.trailer {
        rewrite_object(value, replacements);
    }
    for duplicate_id in replacements.keys() {
        document.objects.remove(duplicate_id);
    }
}

/// Merge fully identical stream objects — images, content streams, font
/// programs, form XObjects — into one canonical object each, rewriting every
/// incoming reference. Fully lossless: dictionaries must match key-for-key
/// (references only merge when they already point at the same object) and the
/// content bytes must be identical. Returns `(images_merged, other_merged)`.
///
/// Streams are pre-bucketed by `(content.len(), dict.len())` so unique
/// streams (the common case for distinct JPEG pages) skip hashing their
/// payload bytes completely.
fn dedupe_identical_streams(document: &mut Document) -> (u32, u32) {
    let mut buckets: HashMap<(usize, usize), Vec<ObjectId>> = HashMap::new();
    for (&id, object) in &document.objects {
        if let Object::Stream(stream) = object {
            buckets
                .entry((stream.content.len(), stream.dict.len()))
                .or_default()
                .push(id);
        }
    }

    let mut replacements: HashMap<ObjectId, ObjectId> = HashMap::new();
    let mut images_merged = 0u32;
    let mut other_merged = 0u32;

    for ids in buckets.into_values() {
        if ids.len() < 2 {
            continue;
        }
        let mut by_hash: HashMap<u64, Vec<ObjectId>> = HashMap::with_capacity(ids.len());
        for id in ids {
            let Some(Object::Stream(stream)) = document.objects.get(&id) else {
                continue;
            };
            let hash = stream_fingerprint(stream);
            let candidates = by_hash.entry(hash).or_default();
            // Verify exact equality — a hash alone must never merge streams.
            let matched = candidates.iter().copied().find(|&first_id| {
                matches!(
                    (document.objects.get(&first_id), document.objects.get(&id)),
                    (Some(first), Some(dup)) if objects_equivalent(first, dup)
                )
            });
            match matched {
                Some(first_id) => {
                    replacements.insert(id, first_id);
                    if is_image_stream(stream) {
                        images_merged += 1;
                    } else {
                        other_merged += 1;
                    }
                }
                None => {
                    candidates.push(id);
                }
            }
        }
    }

    if !replacements.is_empty() {
        dedupe_apply_replacements(document, &replacements);
    }

    (images_merged, other_merged)
}

// ---------------------------------------------------------------------------
// Image stream batch optimization
// ---------------------------------------------------------------------------

/// Run one image optimization, converting a decoder panic into a per-image
/// skip. The decoders face hostile input; a panic in one image must leave
/// that image untouched (the skip path restores the originals) instead of
/// taking down the whole task or process.
fn optimization_or_panic(
    optimize: impl FnOnce() -> Result<ImageOptimization, AppError>,
) -> Result<ImageOptimization, AppError> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(optimize)) {
        Ok(result) => result,
        Err(payload) => {
            let reason = if let Some(message) = payload.downcast_ref::<&str>() {
                (*message).to_string()
            } else if let Some(message) = payload.downcast_ref::<String>() {
                message.clone()
            } else {
                "unknown panic".to_string()
            };
            Ok(ImageOptimization::Skipped {
                reason: format!("image decoder panicked ({reason}); image left untouched"),
            })
        }
    }
}

/// Extract image streams from the document, optimize them (possibly in
/// parallel), and write the results back.
fn optimize_image_streams<F>(
    document: &mut Document,
    preparation: &DocumentPreparation,
    settings: &CompressionSettings,
    runtime: CompressionRuntime<'_>,
    stats: &mut CompressionStats,
    report_progress: &mut F,
    last_reported_percent: &mut f32,
) -> Result<(), AppError>
where
    F: FnMut(ProgressUpdate),
{
    let image_tasks = take_image_tasks(
        document,
        &preparation.image_object_ids,
        &preparation.shared_smask_ids,
        &preparation.color_space_by_image,
        &preparation.jbig2_globals_by_image,
    );
    if image_tasks.is_empty() {
        report_progress(ProgressUpdate::new(
            "compressing",
            IMAGE_OPTIMIZATION_PROGRESS_END,
        ));
        return Ok(());
    }

    let task_count = image_tasks.len();
    let max_bitmap_estimate = image_tasks
        .iter()
        .map(|task| estimated_decoded_bitmap_bytes(&task.stream))
        .max()
        .unwrap_or(0);
    let worker_count = image_worker_count(task_count, max_bitmap_estimate);
    let skip_policy = SkipPolicy::for_document(task_count, settings.grayscale);

    // --- Serial path (1 worker) ---
    if worker_count <= 1 {
        let mut resizer = fast_image_resize::Resizer::new();
        for (index, task) in image_tasks.into_iter().enumerate() {
            ensure_not_cancelled(runtime.cancel_flag, runtime.task_id)?;
            let ImageTask {
                object_id,
                stream,
                smask,
                color_space,
                jbig2_globals,
                ..
            } = task;
            let optimization = optimization_or_panic(|| {
                optimize_image_stream(
                    &stream,
                    smask.as_ref().map(|(_, smask)| smask),
                    settings,
                    runtime.cancel_flag,
                    runtime.task_id,
                    skip_policy,
                    None,
                    color_space.as_ref(),
                    jbig2_globals.as_deref().map(Vec::as_slice),
                    &mut resizer,
                )
            })?;
            apply_image_optimization(document, object_id, stream, smask, optimization, stats);
            report_progress_if_needed(
                report_progress,
                last_reported_percent,
                OBJECT_SCAN_PROGRESS_END,
                IMAGE_OPTIMIZATION_PROGRESS_END,
                index + 1,
                task_count,
            );
        }
        return Ok(());
    }

    // --- Parallel path: the shared scoped pool (see workers.rs) ---
    let mut completed = 0usize;
    run_worker_pool_with_state(
        image_tasks,
        PoolConfig {
            worker_count,
            buffer: worker_count * CHANNEL_BUFFER_MULTIPLIER,
            cancel_flag: runtime.cancel_flag,
            task_id: runtime.task_id,
        },
        fast_image_resize::Resizer::new,
        |resizer, task: ImageTask| {
            let ImageTask {
                object_id,
                stream,
                smask,
                color_space,
                jbig2_globals,
                ..
            } = task;
            let result = optimization_or_panic(|| {
                optimize_image_stream(
                    &stream,
                    smask.as_ref().map(|(_, smask)| smask),
                    settings,
                    runtime.cancel_flag,
                    runtime.task_id,
                    skip_policy,
                    None,
                    color_space.as_ref(),
                    jbig2_globals.as_deref().map(Vec::as_slice),
                    resizer,
                )
            });
            // The borrowed originals travel back with the outcome so
            // the main thread can restore them on skip.
            ImageTaskOutcome {
                object_id,
                result,
                stream,
                smask,
            }
        },
        |outcome: ImageTaskOutcome| {
            let optimization = outcome.result?;
            apply_image_optimization(
                document,
                outcome.object_id,
                outcome.stream,
                outcome.smask,
                optimization,
                stats,
            );
            completed += 1;
            report_progress_if_needed(
                report_progress,
                last_reported_percent,
                OBJECT_SCAN_PROGRESS_END,
                IMAGE_OPTIMIZATION_PROGRESS_END,
                completed,
                task_count,
            );
            Ok(())
        },
    )?;

    Ok(())
}

/// Remove image streams from the document and return them as tasks, sorted
/// largest-first so the worker pool starts with the heaviest work and avoids
/// the "straggler" problem.
///
/// The `/SMask` stream is *moved* out of the document (not cloned): workers
/// used to hold a second copy of every transparency mask, doubling the memory
/// for scan-heavy files. Masks shared by several images are cloned instead —
/// every sharer must keep a valid target. The originals travel back with the
/// outcome and are restored verbatim on skip.
pub(super) fn take_image_tasks(
    document: &mut Document,
    image_object_ids: &[ObjectId],
    shared_smask_ids: &HashSet<ObjectId>,
    color_spaces: &HashMap<ObjectId, super::colorspace::ImageColorSpaceInfo>,
    jbig2_globals: &HashMap<ObjectId, Arc<Vec<u8>>>,
) -> Vec<ImageTask> {
    let mut tasks = Vec::with_capacity(image_object_ids.len());

    for object_id in image_object_ids.iter().copied() {
        let Some(object) = document.objects.remove(&object_id) else {
            continue;
        };
        match object {
            Object::Stream(stream) => {
                let stream_size = stream.content.len();
                // Resolve /SMask here — workers have no document access.
                let smask = stream
                    .dict
                    .get(b"SMask")
                    .ok()
                    .and_then(|entry| entry.as_reference().ok())
                    .and_then(|smask_id| {
                        if shared_smask_ids.contains(&smask_id) {
                            document
                                .objects
                                .get(&smask_id)
                                .and_then(|object| match object {
                                    Object::Stream(smask_stream) => {
                                        Some((smask_id, smask_stream.clone()))
                                    }
                                    _ => None,
                                })
                        } else {
                            match document.objects.remove(&smask_id) {
                                Some(Object::Stream(smask_stream)) => {
                                    Some((smask_id, smask_stream))
                                }
                                Some(other) => {
                                    // Not a stream after all — put it back untouched.
                                    document.objects.insert(smask_id, other);
                                    None
                                }
                                None => None,
                            }
                        }
                    });
                tasks.push(ImageTask {
                    object_id,
                    stream,
                    smask,
                    color_space: color_spaces.get(&object_id).cloned(),
                    jbig2_globals: jbig2_globals.get(&object_id).cloned(),
                    stream_size,
                });
            }
            other => {
                document.objects.insert(object_id, other);
            }
        }
    }

    // Largest first → heavy tasks start immediately, reducing tail latency.
    tasks.sort_unstable_by_key(|task| std::cmp::Reverse(task.stream_size));
    tasks
}

/// Write an optimization result back into the document. `stream`/`smask` are
/// the moved-out originals: restored verbatim on skip, consumed (dropped) on
/// recompression.
pub(super) fn apply_image_optimization(
    document: &mut Document,
    object_id: ObjectId,
    stream: Stream,
    smask: Option<(ObjectId, Stream)>,
    optimization: ImageOptimization,
    stats: &mut CompressionStats,
) {
    match optimization {
        ImageOptimization::Recompressed {
            stream: mut rebuilt,
            smask: rebuilt_smask,
        } => {
            if rebuilt.dict.get(b"Filter").is_ok_and(|filter| {
                matches!(filter, Object::Name(name) if name.as_slice() == b"CCITTFaxDecode")
            }) {
                stats.images_bilevel_encoded += 1;
            }
            if let Some(smask_stream) = rebuilt_smask {
                let smask_id = document.add_object(smask_stream);
                rebuilt.dict.set("SMask", Object::Reference(smask_id));
            }
            document.objects.insert(object_id, Object::Stream(rebuilt));
            stats.images_recompressed += 1;
        }
        ImageOptimization::Skipped { reason } => {
            document.objects.insert(object_id, Object::Stream(stream));
            if let Some((smask_id, smask_stream)) = smask {
                document
                    .objects
                    .insert(smask_id, Object::Stream(smask_stream));
            }
            record_image_skip(stats, object_id, reason);
        }
    }
}

pub(super) fn record_image_skip(stats: &mut CompressionStats, object_id: ObjectId, reason: String) {
    stats.images_skipped += 1;

    if stats.image_skip_notices >= MAX_IMAGE_SKIP_NOTICES {
        stats.suppressed_skip_notices += 1;
        return;
    }

    stats.image_skip_notices += 1;
    stats.notices.push(
        BackendNotice::new(
            "compress.warning.imageSkipped",
            "warning",
            format!("Skipped image object {:?}: {reason}", object_id),
        )
        .with_value("objectId", format!("{:?}", object_id))
        .with_value("reason", reason),
    );
}

// ---------------------------------------------------------------------------
// Non-image stream compression
// ---------------------------------------------------------------------------

/// Minimum number of eligible streams before parallel compression pays for
/// its thread coordination overhead.
const MIN_PARALLEL_STREAM_OBJECTS: usize = 8;

/// Hard cap on stream-compression threads; each holds one stream at a time
/// and deflate working memory is small, so this stays generous.
const MAX_STREAM_WORKERS: usize = 8;

/// Eligibility check: uncompressed, compressible, and large enough for
/// deflate to plausibly win. Runs on the scan thread per object.
fn stream_is_compressible(stream: &Stream) -> bool {
    !stream.is_compressed()
        && stream.allows_compression
        && stream.content.len() >= MIN_COMPRESSIBLE_STREAM_BYTES
}

/// Deflate-compress a batch of eligible non-image streams in parallel.
/// Streams are sorted largest-first and pulled dynamically through
/// `run_worker_pool` so one oversized stream cannot stall a fixed chunk.
fn compress_non_image_streams(
    document: &mut Document,
    candidate_ids: &[ObjectId],
    cancel_flag: &Arc<AtomicBool>,
    task_id: &str,
) -> Result<usize, AppError> {
    // Move the candidates out so workers own each stream exclusively.
    let mut taken: Vec<(ObjectId, Stream)> = candidate_ids
        .iter()
        .filter_map(|&object_id| match document.objects.remove(&object_id) {
            Some(Object::Stream(stream)) => Some((object_id, stream)),
            Some(other) => {
                document.objects.insert(object_id, other);
                None
            }
            None => None,
        })
        .collect();

    // Largest first → heavy streams start immediately, eliminating straggler tails.
    taken.sort_unstable_by_key(|(_, stream)| std::cmp::Reverse(stream.content.len()));

    let worker_count = stream_worker_count(taken.len());
    if worker_count <= 1 {
        let mut compressed = 0;
        for (object_id, mut stream) in taken {
            if cancel_flag.load(Ordering::Relaxed) {
                document.objects.insert(object_id, Object::Stream(stream));
                continue;
            }
            if stream.compress().is_ok() {
                compressed += 1;
            }
            document.objects.insert(object_id, Object::Stream(stream));
        }
        ensure_not_cancelled(cancel_flag, task_id)?;
        return Ok(compressed);
    }

    let mut compressed = 0usize;
    run_worker_pool(
        taken,
        worker_count,
        worker_count * CHANNEL_BUFFER_MULTIPLIER,
        cancel_flag,
        task_id,
        |(object_id, mut stream)| {
            let ok = stream.compress().is_ok();
            (object_id, stream, ok)
        },
        |(object_id, stream, ok)| {
            if ok {
                compressed += 1;
            }
            document.objects.insert(object_id, Object::Stream(stream));
            Ok(())
        },
    )?;

    ensure_not_cancelled(cancel_flag, task_id)?;
    Ok(compressed)
}

fn stream_worker_count(candidate_count: usize) -> usize {
    if candidate_count < MIN_PARALLEL_STREAM_OBJECTS {
        return 1;
    }
    let available = thread::available_parallelism()
        .map(|value| value.get())
        .unwrap_or(1);
    available
        .saturating_sub(1)
        .clamp(1, MAX_STREAM_WORKERS)
        .min(candidate_count)
}

// ---------------------------------------------------------------------------
// PDF dictionary helpers
// ---------------------------------------------------------------------------

fn is_image_stream(stream: &Stream) -> bool {
    // Byte-wise comparison — allocation-free, unlike optional_name, because
    // this runs against every stream in the document.
    matches!(stream.dict.get(b"Subtype"), Ok(Object::Name(name)) if name.as_slice() == b"Image")
}

/// The document's largest image edge (max of `/Width`//`/Height` over all
/// image XObjects) — the reference edge for percent-based size caps. `None`
/// when the document carries no readable image dimensions.
pub(crate) fn document_max_image_edge(document: &Document) -> Option<u32> {
    document
        .objects
        .values()
        .filter_map(|object| {
            let Object::Stream(stream) = object else {
                return None;
            };
            if !is_image_stream(stream) {
                return None;
            }
            let width = optional_integer(stream, b"Width").filter(|value| *value > 0)?;
            let height = optional_integer(stream, b"Height").filter(|value| *value > 0)?;
            u32::try_from(width.max(height)).ok()
        })
        .max()
}

// ---------------------------------------------------------------------------
// Metadata removal
// ---------------------------------------------------------------------------

fn remove_metadata(document: &mut Document) -> bool {
    let mut removed = false;

    if document.trailer.remove(b"Info").is_some() {
        removed = true;
    }

    let root_ref = document
        .trailer
        .get(b"Root")
        .ok()
        .and_then(|o| o.as_reference().ok());

    if let Some(root_ref) = root_ref {
        let meta_ref = document
            .objects
            .get(&root_ref)
            .and_then(|o| o.as_dict().ok())
            .and_then(|d| d.get(b"Metadata").ok())
            .and_then(|o| o.as_reference().ok());

        if let Some(meta_ref) = meta_ref {
            document.objects.remove(&meta_ref);
            removed = true;
        }

        if let Some(Object::Dictionary(root_dict)) = document.objects.get_mut(&root_ref) {
            if root_dict.remove(b"Metadata").is_some() {
                removed = true;
            }
        }
    }

    removed
}

// ---------------------------------------------------------------------------
// Worker pool sizing
// ---------------------------------------------------------------------------

/// Soft budget for concurrently-held decoded bitmaps across the image worker
/// pool. The pool used to run a fixed 8 workers: eight concurrent decodes of
/// large scans (an 8000×8000 RGB page decodes to ~192 MB) can transiently
/// hold multiple GiB. Workers are bounded by this budget divided by the
/// largest single per-worker transient estimate.
pub(crate) const IMAGE_DECODE_MEMORY_BUDGET_BYTES: u64 = 1024 * 1024 * 1024;

/// Estimate the peak transient memory a worker holds while decoding, resizing,
/// and progressive-JPEG encoding `stream`.
///
/// - `JPXDecode`: OpenJPEG buffers 4 bytes/sample/component (`opj_image_t`)
///   next to the assembled RGB plane — 19 bytes/pixel worst case.
/// - `DeviceCMYK`: 4-channel source + converted 3-channel RGB + resize/encode
///   working buffers — ~11 bytes/pixel.
/// - `DCTDecode` / RGB: decoded RGB plane (3 B/px) + resize destination &
///   convolution buffer (~2-3 B/px) + progressive DCT coefficient buffers
///   (~4-6 B/px) — ~9 bytes/pixel transient peak.
/// - Fallback without readable dimensions: ~24× the compressed stream length.
pub(crate) fn estimated_decoded_bitmap_bytes(stream: &Stream) -> u64 {
    let bytes_per_pixel: u64 = if filter_names_contain(stream, b"JPXDecode") {
        19
    } else if matches!(stream.dict.get(b"ColorSpace"), Ok(Object::Name(name)) if name.as_slice() == b"DeviceCMYK")
    {
        11
    } else {
        9
    };
    match pixel_count(stream) {
        Some(pixels) => pixels.saturating_mul(bytes_per_pixel),
        None => (stream.content.len() as u64).saturating_mul(24),
    }
}

/// Does the stream's `/Filter` chain (name or array form) contain `name`?
fn filter_names_contain(stream: &Stream, name: &[u8]) -> bool {
    match stream.dict.get(b"Filter") {
        Ok(Object::Name(current)) => current.as_slice() == name,
        Ok(Object::Array(items)) => items
            .iter()
            .any(|item| matches!(item, Object::Name(current) if current.as_slice() == name)),
        _ => false,
    }
}

/// Decide how many worker threads to use for image optimization under the
/// default decode memory budget.
pub(crate) fn image_worker_count(task_count: usize, max_estimated_bitmap_bytes: u64) -> usize {
    image_worker_count_with_budget(
        task_count,
        max_estimated_bitmap_bytes,
        IMAGE_DECODE_MEMORY_BUDGET_BYTES,
    )
}

/// Decide how many worker threads to use under an explicit transient memory
/// budget (target-size search deducts its retained bitmap cache budget before
/// sizing the worker pool so cache + worker transient peaks never stack).
pub(crate) fn image_worker_count_with_budget(
    task_count: usize,
    max_estimated_bitmap_bytes: u64,
    memory_budget_bytes: u64,
) -> usize {
    if task_count < MIN_PARALLEL_IMAGE_OBJECTS {
        return 1;
    }

    let available = thread::available_parallelism()
        .map(|v| v.get())
        .unwrap_or(1);
    if available <= 1 {
        return 1;
    }

    let usable = available.saturating_sub(1).max(1);
    // A missing estimate (`checked_div` → None) or a bitmap larger than the
    // whole budget still allows one worker — the pool never goes to zero.
    let memory_cap = memory_budget_bytes
        .checked_div(max_estimated_bitmap_bytes)
        .map_or(MAX_IMAGE_WORKERS, |n| (n as usize).max(1));
    task_count
        .min(usable)
        .min(MAX_IMAGE_WORKERS)
        .min(memory_cap)
}

// ---------------------------------------------------------------------------
// Progress reporting
// ---------------------------------------------------------------------------

/// Report progress only when the percentage advanced by ≥ 3 points or the
/// batch is complete. Avoids flooding the IPC channel with tiny updates.
fn report_progress_if_needed<F>(
    report_progress: &mut F,
    last_reported_percent: &mut f32,
    start_percent: f32,
    end_percent: f32,
    completed: usize,
    total: usize,
) where
    F: FnMut(ProgressUpdate),
{
    let total = total.max(1);
    let ratio = completed as f32 / total as f32;
    let next = start_percent + (end_percent - start_percent) * ratio;

    if next - *last_reported_percent >= 3.0 || completed >= total {
        *last_reported_percent = next;
        report_progress(ProgressUpdate::new("compressing", next.min(end_percent)));
    }
}

// ---------------------------------------------------------------------------
// File path helpers
// ---------------------------------------------------------------------------

/// Removes an output-name placeholder when a run dies before writing real
/// bytes: a 0-byte leftover would both confuse users and steal the name
/// from the next attempt's allocation. Runs on early returns and panics;
/// once the final write (or an explicit removal) has happened, the file is
/// no longer empty and the guard is a no-op.
pub(crate) struct OutputClaimGuard(pub(crate) PathBuf);

impl Drop for OutputClaimGuard {
    fn drop(&mut self) {
        if let Ok(metadata) = fs::metadata(&self.0) {
            if metadata.len() == 0 {
                let _ = fs::remove_file(&self.0);
            }
        }
    }
}

/// Pick the output path for `input_path` according to `settings.output_dir`,
/// with the `__optimized-<preset>` naming and collision suffixes. Shared with
/// the target-size search, which materializes next to the source file.
pub(crate) fn build_output_path(
    input_path: &Path,
    settings: &CompressionSettings,
) -> Result<PathBuf, AppError> {
    let parent = if let Some(output_dir) = &settings.output_dir {
        let p = PathBuf::from(output_dir);
        if !p.exists() {
            return Err(AppError::PdfBuild(format!(
                "Output directory does not exist: {output_dir}"
            )));
        }
        p
    } else {
        input_path
            .parent()
            .ok_or_else(|| {
                AppError::PdfBuild(
                    "Could not determine the source directory for the output PDF.".into(),
                )
            })?
            .to_path_buf()
    };

    let stem = input_path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| AppError::PdfBuild("Could not read the source filename.".into()))?;

    let base_name = format!("{stem}__optimized-{}", settings.preset.as_label());

    // Atomically claim the name: two concurrent jobs exporting the same
    // basename to one directory would otherwise both pass an `exists()`
    // check and overwrite each other's result. The winner creates an empty
    // placeholder that its own final write truncates (and its
    // "did not shrink" branch removes); losers move on to the next suffix.
    for attempt in 0..100u16 {
        let suffix = if attempt == 0 {
            String::new()
        } else {
            format!("-{attempt}")
        };

        let candidate = parent.join(format!("{base_name}{suffix}.pdf"));
        match fs::File::options()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(_) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(AppError::Io(error));
            }
        }
    }

    Err(AppError::PdfBuild(
        "Could not find a free output filename after many attempts.".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_treats_legacy_pid_temp_names_as_user_files() {
        // The old writer used predictable `<output>.<pid>.tmp` names. The
        // RAII writer owns exactly one random-named temporary, so a stray
        // file with the legacy name is just a user file: never truncated,
        // never swept, and the output still lands.
        let dir = tempfile::tempdir().expect("tempdir");
        let output = dir.path().join("out.pdf");
        let sentinel = dir
            .path()
            .join(format!("out.pdf.{}.tmp", std::process::id()));
        std::fs::write(&sentinel, b"SENTINEL").expect("seed sentinel");

        write_output_atomically(&output, b"NEW CONTENT").expect("atomic write succeeds");

        assert_eq!(
            std::fs::read(&output).expect("output exists"),
            b"NEW CONTENT",
            "the output must carry the written bytes"
        );
        assert_eq!(
            std::fs::read(&sentinel).expect("sentinel survives"),
            b"SENTINEL",
            "a legacy-named sibling is an ordinary user file and must survive"
        );
    }

    #[test]
    fn claim_guard_preserves_all_sibling_files() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("out.pdf");
        let sibling = dir.path().join("out.pdf.user-backup.tmp");
        fs::write(&output, b"output").unwrap();
        fs::write(&sibling, b"backup").unwrap();
        drop(OutputClaimGuard(output.clone()));
        assert_eq!(fs::read(output).unwrap(), b"output");
        assert_eq!(fs::read(sibling).unwrap(), b"backup");
    }

    #[test]
    fn claim_guard_removes_an_empty_claim_placeholder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let output = dir.path().join("claim.pdf");
        std::fs::write(&output, b"").expect("seed empty claim");
        drop(OutputClaimGuard(output.clone()));
        assert!(
            !output.exists(),
            "an unclaimed 0-byte placeholder is removed"
        );
    }

    #[test]
    fn worker_count_stays_serial_below_parallel_threshold() {
        assert_eq!(image_worker_count(0, 0), 1);
        assert_eq!(image_worker_count(1, 0), 1);
        assert_eq!(image_worker_count(MIN_PARALLEL_IMAGE_OBJECTS - 1, 0), 1);
    }

    #[test]
    fn worker_count_is_bounded_by_tasks_and_cap() {
        for count in [3usize, 16, 512] {
            let workers = image_worker_count(count, 0);
            assert!(workers >= 1, "workers must be at least 1");
            assert!(workers <= count, "workers must not exceed the task count");
            assert!(workers <= MAX_IMAGE_WORKERS, "workers must respect the cap");
        }
    }

    #[test]
    fn worker_count_shrinks_under_memory_pressure() {
        // A 192 MB worst-case bitmap (8000×8000 RGB) caps the pool at
        // budget / bitmap-bytes workers regardless of core count.
        let large_bitmap: u64 = 192 * 1024 * 1024;
        let workers = image_worker_count(64, large_bitmap);
        assert!(workers >= 1);
        assert!(
            workers <= (IMAGE_DECODE_MEMORY_BUDGET_BYTES / large_bitmap) as usize,
            "decode memory budget must bound the worker count"
        );
    }

    #[test]
    fn bitmap_estimates_scale_with_codec_memory() {
        use lopdf::{dictionary, Stream};

        // Same 2000×1500 geometry: a progressive JPEG/RGB worker holds ~27 MB
        // transiently (9 B/px: decoded + resized + progressive DCT buffers),
        // DeviceCMYK ~33 MB (11 B/px), JPX ~57 MB (19 B/px). The pool shrinks
        // as the per-image worst case grows.
        let jpeg_stream = Stream::new(
            dictionary! { "Width" => 2000, "Height" => 1500, "Filter" => "DCTDecode" },
            vec![0u8; 1024],
        );
        let cmyk_stream = Stream::new(
            dictionary! { "Width" => 2000, "Height" => 1500, "ColorSpace" => "DeviceCMYK" },
            vec![0u8; 1024],
        );
        let jpx_stream = Stream::new(
            dictionary! { "Width" => 2000, "Height" => 1500, "Filter" => "JPXDecode" },
            vec![0u8; 1024],
        );
        assert_eq!(estimated_decoded_bitmap_bytes(&jpeg_stream), 27_000_000);
        assert_eq!(estimated_decoded_bitmap_bytes(&cmyk_stream), 33_000_000);
        assert_eq!(estimated_decoded_bitmap_bytes(&jpx_stream), 57_000_000);
    }

    #[test]
    fn worker_count_respects_reduced_target_search_budget() {
        let per_worker = 128 * 1024 * 1024;
        let full = image_worker_count_with_budget(16, per_worker, 1024 * 1024 * 1024);
        let constrained = image_worker_count_with_budget(16, per_worker, 256 * 1024 * 1024);
        assert!(
            constrained <= 2,
            "256 MiB / 128 MiB allows at most 2 workers"
        );
        assert!(constrained <= full);
    }

    #[test]
    fn bucketed_dedupe_merges_matching_streams_and_keeps_unique_ones() {
        use lopdf::{dictionary, Stream};

        let mut doc = Document::with_version("1.5");
        let dup_a = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 10 },
            vec![1, 2, 3, 4],
        ));
        let dup_b = doc.add_object(Stream::new(
            dictionary! { "Width" => 10, "Subtype" => "Image", "Type" => "XObject" },
            vec![1, 2, 3, 4],
        ));
        let same_len_diff_bytes = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 10 },
            vec![9, 9, 9, 9],
        ));
        let unique_len = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 10 },
            vec![7; 17],
        ));
        let holder = doc.add_object(dictionary! {
            "A" => Object::Reference(dup_a),
            "B" => Object::Reference(dup_b),
            "C" => Object::Reference(same_len_diff_bytes),
            "D" => Object::Reference(unique_len),
        });

        let (images_merged, other_merged) = dedupe_identical_streams(&mut doc);
        assert_eq!(images_merged, 1);
        assert_eq!(other_merged, 0);
        assert!(doc.objects.contains_key(&dup_a));
        assert!(!doc.objects.contains_key(&dup_b));
        assert!(doc.objects.contains_key(&same_len_diff_bytes));
        assert!(doc.objects.contains_key(&unique_len));

        let holder_dict = doc.objects.get(&holder).unwrap().as_dict().unwrap();
        assert_eq!(
            holder_dict.get(b"B").unwrap().as_reference().unwrap(),
            dup_a,
            "duplicate reference must be rewritten to canonical id"
        );
    }

    #[test]
    fn jpx_estimates_shrink_the_worker_pool() {
        // An 8000×8000 JPX page holds ~1.2 GB at 19 bytes/pixel — the pool
        // drops to a single worker instead of decoding several in parallel.
        let jpx_bitmap: u64 = 8000 * 8000 * 19;
        assert_eq!(image_worker_count(64, jpx_bitmap), 1);
    }

    #[test]
    fn input_size_guard_rejects_oversized_files() {
        assert!(ensure_input_size_supported(1024).is_ok());
        assert!(matches!(
            ensure_input_size_supported(3 * 1024 * 1024 * 1024),
            Err(AppError::InputTooLarge { .. })
        ));
    }
}
