//! JBIG2 (ITU T.88) image-stream decoding — pure Rust via `hayro-jbig2`.
//! JBIG2（ITU T.88）图像流解码 — 经 hayro-jbig2 的纯 Rust 实现。
//!
//! Scanned text pages compressed with JBIG2 are the last major input codec
//! gap; decoded planes are near-bilevel by construction and flow into the
//! existing G4/JPEG outlets like every other decode path.
//!
//! Gate discipline mirrors the CCITT/JPX shape gates: `jbig2_input_shape`
//! decides decodability from the stream dictionary alone (single-element
//! filter chain, plain dimensions, a `/DecodeParms` restricted to the one
//! parameter JBIG2Decode defines — `/JBIG2Globals` — and no `/Decode`), and
//! the shared `stream_filter_info` + analyzer mirror pick it up. The
//! document-level context is the `/JBIG2Globals` segment stream: it is
//! resolved once in `prepare_document` (while the document is intact) from
//! `/DecodeParms` — the standard location (spec Table 8/ISO 32000-2) — with
//! the stream-dictionary top level as a nonstandard fallback, and carried
//! to the decoder alongside the stream — the same pre-resolution pattern
//! the ICC color spaces use.
//!
//! The decoder feeds a local push-based sink that assembles an 8-bit luma
//! plane directly (black = 0, white = 255 — matching DeviceGray semantics
//! of the rebuilt stream), skipping the intermediate bitmap buffer the
//! `image` integration would allocate.

use image::DynamicImage;
use lopdf::{Object, Stream};

use super::optional_integer;
use crate::error::AppError;

/// Decodable JBIG2 input shape, shared by the filter gate and the decoder.
#[derive(Clone, Copy, Debug)]
pub(super) struct Jbig2InputShape {
    width: u32,
    height: u32,
}

/// Validate that a JBIG2 stream uses a shape this engine can decode.
/// Rejected: missing/oversized dimensions (the ceiling matches the JPEG
/// format limit the re-encoder enforces), a `/DecodeParms` carrying anything
/// beyond the one parameter JBIG2Decode defines — `/JBIG2Globals` as a
/// stream reference (spec Table 8; an empty dict is legal and parameter-
/// less) —, `/Decode` component mappings, and non-single-element filter
/// chains (the caller checks the chain).
pub(super) fn jbig2_input_shape(stream: &Stream) -> Option<Jbig2InputShape> {
    let width = optional_integer(stream, b"Width")?;
    let height = optional_integer(stream, b"Height")?;
    // Never let hostile dimensions reach the decoded-plane allocation: a
    // negative i64 would wrap to a huge value at the `as u32` cast, and the
    // per-edge ceiling alone does not bound the pixel product (the sink
    // allocates width × height up front).
    let (width, height) = super::image_dims_within_budget(width, height)?;
    if let Ok(parms) = stream.dict.get(b"DecodeParms") {
        let Object::Dictionary(parms) = &parms else {
            return None;
        };
        for (key, value) in parms {
            if key.as_slice() != b"JBIG2Globals" {
                return None;
            }
            if !matches!(value, Object::Reference(_) | Object::Stream(_)) {
                return None;
            }
        }
    }
    if stream.dict.get(b"Decode").is_ok() {
        return None;
    }
    Some(Jbig2InputShape { width, height })
}

/// Push-based decode sink: assembles the decoded bilevel plane as an 8-bit
/// luma image (black = 0), reusing the row-padded allocation pattern of
/// the CCITT expanders.
struct PlaneSink {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    written: usize,
    row: usize,
}

impl PlaneSink {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0u8; width as usize * height as usize],
            written: 0,
            row: 0,
        }
    }

    fn fill(&mut self, black: bool, count: u32) {
        let value = if black { 0 } else { 255 };
        let limit = self.pixels.len();
        let mut remaining = count as usize;
        while remaining > 0 && self.written < limit {
            let row_end = (self.row + 1) * self.width as usize;
            let take = remaining
                .min(row_end - self.written)
                .min(limit - self.written);
            self.pixels[self.written..self.written + take].fill(value);
            self.written += take;
            remaining -= take;
        }
    }

    fn finish(self) -> Option<DynamicImage> {
        if self.written != self.pixels.len() {
            return None;
        }
        image::GrayImage::from_raw(self.width, self.height, self.pixels)
            .map(DynamicImage::ImageLuma8)
    }
}

impl hayro_jbig2::Decoder for PlaneSink {
    fn push_pixel(&mut self, black: bool) {
        self.fill(black, 1);
    }

    fn push_pixel_chunk(&mut self, black: bool, chunk_count: u32) {
        self.fill(black, chunk_count * 8);
    }

    fn next_line(&mut self) {
        // Rows are already contiguous in the linear buffer; the sink only
        // tracks the row boundary for the clamping in `fill`.
        self.row += 1;
    }
}

/// Maximum JBIG2 segments allowed across globals + page stream.
const MAX_JBIG2_SEGMENTS: usize = 65_536;

/// Maximum referred-to segments on a single segment header (bounds both our
/// scan and `hayro_jbig2`'s `Vec::with_capacity(referred_to_count)`).
const MAX_JBIG2_REFERRED_SEGMENTS: usize = 65_536;

/// Maximum cumulative pixels across all internal JBIG2 regions/patterns.
const MAX_JBIG2_TOTAL_REGION_PIXELS: u64 = super::MAX_DECODE_PIXELS * 4;

/// Maximum symbols declared by a single Symbol Dictionary segment.
const MAX_JBIG2_SYMBOLS: u32 = 1_000_000;

/// Pre-decode validation of JBIG2 embedded segment headers (ITU-T T.88 §7.2,
/// §7.4). Enforces the shared decode pixel budget not only on PageInformation,
/// but also on every internal region (text/halftone/generic/refinement),
/// pattern dictionary, halftone grid, and symbol dictionary BEFORE
/// `hayro_jbig2` parses or allocates any bitmaps.
fn validate_jbig2_segments(
    data: &[u8],
    globals: Option<&[u8]>,
    expected_width: u32,
    expected_height: u32,
) -> Result<(), AppError> {
    let mut segment_count = 0usize;
    let mut total_region_pixels = 0u64;
    let mut saw_page_info = false;
    let mut page_height_unknown = false;
    let mut max_stripe_height = 0u32;

    for chunk in globals.into_iter().chain(std::iter::once(data)) {
        let mut pos = 0usize;
        while pos < chunk.len() {
            segment_count += 1;
            if segment_count > MAX_JBIG2_SEGMENTS {
                return Err(AppError::PdfBuild(
                    "JBIG2 stream exceeds the segment count budget".into(),
                ));
            }
            if pos + 6 > chunk.len() {
                return Err(AppError::PdfBuild("truncated JBIG2 segment header".into()));
            }
            let seg_number =
                u32::from_be_bytes([chunk[pos], chunk[pos + 1], chunk[pos + 2], chunk[pos + 3]]);
            let flags = chunk[pos + 4];
            let seg_type = flags & 0x3F;
            let page_assoc_long = (flags & 0x40) != 0;
            pos += 5;

            let count_byte = chunk[pos];
            pos += 1;
            let short_count = (count_byte >> 5) & 0x07;
            if short_count == 5 || short_count == 6 {
                return Err(AppError::PdfBuild(
                    "JBIG2 segment has invalid referred-to count".into(),
                ));
            }
            let referred_count: usize = if short_count < 7 {
                usize::from(short_count)
            } else {
                if pos + 3 > chunk.len() {
                    return Err(AppError::PdfBuild(
                        "truncated JBIG2 long referred-to count".into(),
                    ));
                }
                let count = u32::from_be_bytes([
                    count_byte & 0x1F,
                    chunk[pos],
                    chunk[pos + 1],
                    chunk[pos + 2],
                ]) as usize;
                pos += 3;
                if count > MAX_JBIG2_REFERRED_SEGMENTS {
                    return Err(AppError::PdfBuild(
                        "JBIG2 segment exceeds referred-to segment budget".into(),
                    ));
                }
                let retention_bytes = count.saturating_add(1).div_ceil(8);
                pos = pos
                    .checked_add(retention_bytes)
                    .filter(|&end| end <= chunk.len())
                    .ok_or_else(|| AppError::PdfBuild("truncated JBIG2 retention flags".into()))?;
                count
            };

            let ref_size = if seg_number <= 256 {
                1usize
            } else if seg_number <= 65_536 {
                2usize
            } else {
                4usize
            };
            let ref_bytes = referred_count
                .checked_mul(ref_size)
                .ok_or_else(|| AppError::PdfBuild("JBIG2 referred-to length overflow".into()))?;
            pos = pos
                .checked_add(ref_bytes)
                .filter(|&end| end <= chunk.len())
                .ok_or_else(|| AppError::PdfBuild("truncated JBIG2 referred-to list".into()))?;

            let page_assoc_bytes = if page_assoc_long { 4usize } else { 1usize };
            pos = pos
                .checked_add(page_assoc_bytes)
                .filter(|&end| end <= chunk.len())
                .ok_or_else(|| AppError::PdfBuild("truncated JBIG2 page association".into()))?;

            if pos + 4 > chunk.len() {
                return Err(AppError::PdfBuild(
                    "truncated JBIG2 segment data length".into(),
                ));
            }
            let data_length =
                u32::from_be_bytes([chunk[pos], chunk[pos + 1], chunk[pos + 2], chunk[pos + 3]]);
            pos += 4;

            let (seg_data, unknown_len) = if data_length == 0xFFFF_FFFF {
                // Unknown length is only legal for ImmediateGenericRegion (38);
                // inspect the region header from the remaining slice and stop
                // scanning since subsequent segment boundaries require decode.
                if seg_type != 38 {
                    return Err(AppError::PdfBuild(
                        "JBIG2 unknown data length on non-generic segment".into(),
                    ));
                }
                (&chunk[pos..], true)
            } else {
                let len = data_length as usize;
                let end = pos
                    .checked_add(len)
                    .filter(|&end| end <= chunk.len())
                    .ok_or_else(|| AppError::PdfBuild("truncated JBIG2 segment payload".into()))?;
                let slice = &chunk[pos..end];
                pos = end;
                (slice, false)
            };

            match seg_type {
                // Page Information (7.4.8)
                48 => {
                    if seg_data.len() < 19 {
                        return Err(AppError::PdfBuild("truncated JBIG2 PageInformation".into()));
                    }
                    let page_w =
                        u32::from_be_bytes([seg_data[0], seg_data[1], seg_data[2], seg_data[3]]);
                    let page_h =
                        u32::from_be_bytes([seg_data[4], seg_data[5], seg_data[6], seg_data[7]]);
                    if page_w != expected_width {
                        return Err(AppError::PdfBuild(
                            "JBIG2 page width does not match the stream dictionary".into(),
                        ));
                    }
                    if page_h == 0xFFFF_FFFF {
                        page_height_unknown = true;
                    } else if page_h != expected_height {
                        return Err(AppError::PdfBuild(
                            "JBIG2 page height does not match the stream dictionary".into(),
                        ));
                    }
                    saw_page_info = true;
                }
                // End of Stripe (7.4.10)
                50 => {
                    if seg_data.len() >= 4 {
                        let end_y = u32::from_be_bytes([
                            seg_data[0],
                            seg_data[1],
                            seg_data[2],
                            seg_data[3],
                        ]);
                        let stripe_h = end_y.checked_add(1).ok_or_else(|| {
                            AppError::PdfBuild("JBIG2 stripe height overflow".into())
                        })?;
                        if stripe_h > expected_height {
                            return Err(AppError::PdfBuild(
                                "JBIG2 stripe height exceeds declared height".into(),
                            ));
                        }
                        max_stripe_height = max_stripe_height.max(stripe_h);
                    }
                }
                // Region segments (7.4.1): Text (4,6,7), Halftone (20,22,23),
                // Generic (36,38,39), Generic Refinement (40,42,43).
                4 | 6 | 7 | 20 | 22 | 23 | 36 | 38 | 39 | 40 | 42 | 43 => {
                    if seg_data.len() < 17 {
                        return Err(AppError::PdfBuild(
                            "truncated JBIG2 region segment header".into(),
                        ));
                    }
                    let region_w =
                        u32::from_be_bytes([seg_data[0], seg_data[1], seg_data[2], seg_data[3]]);
                    let region_h =
                        u32::from_be_bytes([seg_data[4], seg_data[5], seg_data[6], seg_data[7]]);
                    if super::image_dims_within_budget(i64::from(region_w), i64::from(region_h))
                        .is_none()
                    {
                        return Err(AppError::PdfBuild(
                            "JBIG2 internal region exceeds the decode budget".into(),
                        ));
                    }
                    let pixels = u64::from(region_w) * u64::from(region_h);
                    total_region_pixels = total_region_pixels.saturating_add(pixels);
                    if total_region_pixels > MAX_JBIG2_TOTAL_REGION_PIXELS {
                        return Err(AppError::PdfBuild(
                            "JBIG2 cumulative region bitmaps exceed the decode budget".into(),
                        ));
                    }
                    // Halftone regions (7.4.5) also allocate a grid of HGW × HGH.
                    if matches!(seg_type, 20 | 22 | 23) {
                        if seg_data.len() < 26 {
                            return Err(AppError::PdfBuild(
                                "truncated JBIG2 halftone region header".into(),
                            ));
                        }
                        let hgw = u32::from_be_bytes([
                            seg_data[18],
                            seg_data[19],
                            seg_data[20],
                            seg_data[21],
                        ]);
                        let hgh = u32::from_be_bytes([
                            seg_data[22],
                            seg_data[23],
                            seg_data[24],
                            seg_data[25],
                        ]);
                        if super::image_dims_within_budget(i64::from(hgw), i64::from(hgh)).is_none()
                        {
                            return Err(AppError::PdfBuild(
                                "JBIG2 halftone grid exceeds the decode budget".into(),
                            ));
                        }
                    }
                }
                // Pattern Dictionary (7.4.4)
                16 => {
                    if seg_data.len() < 7 {
                        return Err(AppError::PdfBuild(
                            "truncated JBIG2 pattern dictionary header".into(),
                        ));
                    }
                    let hdpw = u64::from(seg_data[1]);
                    let hdph = u64::from(seg_data[2]);
                    let graymax =
                        u32::from_be_bytes([seg_data[3], seg_data[4], seg_data[5], seg_data[6]]);
                    let pattern_pixels = (u64::from(graymax) + 1)
                        .saturating_mul(hdpw)
                        .saturating_mul(hdph);
                    if hdpw == 0 || hdph == 0 || pattern_pixels > super::MAX_DECODE_PIXELS {
                        return Err(AppError::PdfBuild(
                            "JBIG2 pattern dictionary exceeds the decode budget".into(),
                        ));
                    }
                    total_region_pixels = total_region_pixels.saturating_add(pattern_pixels);
                    if total_region_pixels > MAX_JBIG2_TOTAL_REGION_PIXELS {
                        return Err(AppError::PdfBuild(
                            "JBIG2 cumulative bitmaps exceed the decode budget".into(),
                        ));
                    }
                }
                // Symbol Dictionary (7.4.2)
                0 => {
                    if seg_data.len() < 2 {
                        return Err(AppError::PdfBuild(
                            "truncated JBIG2 symbol dictionary header".into(),
                        ));
                    }
                    let sd_flags = u16::from_be_bytes([seg_data[0], seg_data[1]]);
                    let sdhuff = (sd_flags & 1) != 0;
                    let sdrefagg = (sd_flags & 2) != 0;
                    let sdtemplate = (sd_flags >> 10) & 3;
                    let at_bytes = if !sdhuff {
                        if sdtemplate == 0 {
                            8usize
                        } else {
                            2usize
                        }
                    } else {
                        0usize
                    };
                    let ref_at_bytes = if sdrefagg && (sd_flags & (1 << 12)) == 0 {
                        4usize
                    } else {
                        0usize
                    };
                    let offset = 2 + at_bytes + ref_at_bytes;
                    if seg_data.len() < offset + 8 {
                        return Err(AppError::PdfBuild(
                            "truncated JBIG2 symbol dictionary counts".into(),
                        ));
                    }
                    let num_ex = u32::from_be_bytes([
                        seg_data[offset],
                        seg_data[offset + 1],
                        seg_data[offset + 2],
                        seg_data[offset + 3],
                    ]);
                    let num_new = u32::from_be_bytes([
                        seg_data[offset + 4],
                        seg_data[offset + 5],
                        seg_data[offset + 6],
                        seg_data[offset + 7],
                    ]);
                    if num_ex > MAX_JBIG2_SYMBOLS || num_new > MAX_JBIG2_SYMBOLS {
                        return Err(AppError::PdfBuild(
                            "JBIG2 symbol dictionary exceeds symbol count budget".into(),
                        ));
                    }
                }
                // End of File (51) stops parsing this chunk.
                51 => break,
                _ => {}
            }

            if unknown_len {
                break;
            }
        }
    }

    if !saw_page_info {
        return Err(AppError::PdfBuild(
            "JBIG2 stream is missing a PageInformation segment".into(),
        ));
    }
    if page_height_unknown && max_stripe_height != expected_height {
        return Err(AppError::PdfBuild(
            "JBIG2 striped height does not match the stream dictionary".into(),
        ));
    }

    Ok(())
}

/// Decode a JBIG2 image stream (embedded organization, Annex D.3) into an
/// 8-bit grayscale plane. `globals` carries the `/JBIG2Globals` segment
/// bytes when the stream references one; shared symbol dictionaries live
/// there, which is why the document resolved it up front.
pub(super) fn decode_jbig2_stream(
    stream: &Stream,
    globals: Option<&[u8]>,
) -> Result<DynamicImage, AppError> {
    let shape = jbig2_input_shape(stream).ok_or_else(|| {
        AppError::PdfBuild("JBIG2 stream does not use a supported decode shape".into())
    })?;
    validate_jbig2_segments(&stream.content, globals, shape.width, shape.height)?;
    let image = hayro_jbig2::Image::new_embedded(&stream.content, globals).map_err(|error| {
        AppError::PdfBuild(format!("failed to decode JBIG2 image stream: {error:?}"))
    })?;
    if image.width() != shape.width || image.height() != shape.height {
        return Err(AppError::PdfBuild(
            "JBIG2 segment dimensions do not match the stream dictionary".into(),
        ));
    }

    let mut sink = PlaneSink::new(shape.width, shape.height);
    image
        .decode(&mut sink)
        .map_err(|error| AppError::PdfBuild(format!("failed to decode JBIG2 pixels: {error:?}")))?;
    sink.finish()
        .ok_or_else(|| AppError::PdfBuild("JBIG2 decode produced mismatched buffer".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::JBIG2_SCAN;
    use lopdf::dictionary;

    fn jbig2_stream(content: &[u8], width: i64, height: i64) -> Stream {
        Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => width,
                "Height" => height,
                "BitsPerComponent" => 1,
                "Filter" => "JBIG2Decode",
            },
            content.to_vec(),
        )
    }

    #[test]
    fn standalone_form_also_parses() {
        // Diagnostic companion: the committed asset is derived by stripping
        // the 8-byte standalone file header; this pins that the source file
        // itself parses through `Image::new`, isolating embedded-form
        // issues from codestream issues.
        let data = include_bytes!("../../assets/jbig2-scan-file.jbig2");
        let image = hayro_jbig2::Image::new(data)
            .unwrap_or_else(|error| panic!("standalone form must parse: {error:?}"));
        let (width, height) = crate::testutil::jbig2_scan_dimensions();
        assert_eq!((image.width(), image.height()), (width, height));
    }

    #[test]
    fn committed_scan_decodes_to_a_bilevel_plane() {
        // The committed fixture is a symbol-dictionary text page from the
        // hayro conformance assets (see scripts/make-jbig2-fixture.sh). The
        // pixel ground truth has no independent encoder to derive from, so
        // this asserts the structural contract (dimensions, bilevel, both
        // poles present); the end-to-end fidelity anchor is the poppler
        // render comparison in the integration tests.
        let (width, height) = crate::testutil::jbig2_scan_dimensions();
        let stream = jbig2_stream(JBIG2_SCAN, i64::from(width), i64::from(height));
        let plane = decode_jbig2_stream(&stream, None)
            .unwrap_or_else(|error| panic!("committed scan must decode: {error}"));
        let decoded = plane.to_luma8();
        assert_eq!(decoded.dimensions(), (width, height));
        let raw = decoded.as_raw();
        assert!(
            raw.contains(&0) && raw.contains(&255),
            "a text scan must contain both black and white pixels"
        );
    }

    #[test]
    fn shape_gate_rejects_hostile_shapes() {
        let (width, height) = crate::testutil::jbig2_scan_dimensions();
        assert!(jbig2_input_shape(&jbig2_stream(JBIG2_SCAN, 0, i64::from(height))).is_none());
        assert!(jbig2_input_shape(&jbig2_stream(JBIG2_SCAN, 65_536, i64::from(height))).is_none());
        // Each edge passes its cap; the 4.29 Gpx product must not (the sink
        // allocates width × height up front).
        assert!(jbig2_input_shape(&jbig2_stream(JBIG2_SCAN, 65_535, 65_535)).is_none());
        let mut with_parms = jbig2_stream(JBIG2_SCAN, i64::from(width), i64::from(height));
        with_parms
            .dict
            .set("DecodeParms", dictionary! { "K" => -1 });
        assert!(jbig2_input_shape(&with_parms).is_none());
        let mut with_decode = jbig2_stream(JBIG2_SCAN, i64::from(width), i64::from(height));
        with_decode.dict.set("Decode", vec![0.into(), 1.into()]);
        assert!(jbig2_input_shape(&with_decode).is_none());
        // The well-formed shape passes.
        assert!(jbig2_input_shape(&jbig2_stream(
            JBIG2_SCAN,
            i64::from(width),
            i64::from(height)
        ))
        .is_some());
    }

    #[test]
    fn garbage_content_fails_cleanly() {
        let (width, height) = crate::testutil::jbig2_scan_dimensions();
        let stream = jbig2_stream(b"garbage segments", i64::from(width), i64::from(height));
        assert!(decode_jbig2_stream(&stream, None).is_err());
    }

    #[test]
    fn dimension_mismatch_is_rejected() {
        let (width, height) = crate::testutil::jbig2_scan_dimensions();
        let stream = jbig2_stream(JBIG2_SCAN, i64::from(width) + 7, i64::from(height));
        assert!(decode_jbig2_stream(&stream, None).is_err());
    }

    #[test]
    fn oversized_internal_region_is_rejected_before_decode() {
        // Segment 0: PageInformation declaring a small 16×16 page.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0u32.to_be_bytes()); // seg_num = 0
        bytes.push(48); // PageInformation, 1-byte page assoc
        bytes.push(0); // 0 referred-to segments
        bytes.push(1); // page 1
        bytes.extend_from_slice(&19u32.to_be_bytes()); // data_length = 19
        let mut page_info = vec![0u8; 19];
        page_info[0..4].copy_from_slice(&16u32.to_be_bytes());
        page_info[4..8].copy_from_slice(&16u32.to_be_bytes());
        bytes.extend_from_slice(&page_info);

        // Segment 1: ImmediateGenericRegion (type 38) declaring 65535×65535!
        bytes.extend_from_slice(&1u32.to_be_bytes()); // seg_num = 1
        bytes.push(38); // ImmediateGenericRegion
        bytes.push(0); // 0 referred-to segments
        bytes.push(1); // page 1
        bytes.extend_from_slice(&18u32.to_be_bytes()); // data_length = 18
        let mut region = vec![0u8; 18];
        region[0..4].copy_from_slice(&65_535u32.to_be_bytes());
        region[4..8].copy_from_slice(&65_535u32.to_be_bytes());
        bytes.extend_from_slice(&region);

        let stream = jbig2_stream(&bytes, 16, 16);
        let err = decode_jbig2_stream(&stream, None).expect_err("oversized region must fail");
        assert!(err.to_string().contains("budget"));
    }
}
