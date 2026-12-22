//! JPX (JPEG 2000) image-stream decoding — the feature-gated C path.
//! JPX（JPEG 2000）图像流解码 — feature 门控的 C 解码路径。
//!
//! Decoding goes through the `jpeg2k` safe wrapper over `openjpeg-sys`, which
//! compiles vendored OpenJPEG with the plain `cc` crate and links it
//! statically: no cmake at build time and no runtime `libopenjp2` to ship in
//! the installers. The unsafe surface is therefore confined to the vendored
//! FFI bindings; this module only touches the safe API.
//!
//! Gate discipline mirrors the CCITT shape gate: `jpx_input_shape` decides
//! decodability from the stream dictionary alone (cheap, shared with the
//! analyzer via `stream_filter_info`), and `decode_jpx_stream` re-derives the
//! shape before touching C. Everything outside the proven-decodable shape —
//! flate-mixed filter chains, indirect nonstandard parameters, `/Decode`
//! arrays, alpha-tagged components — stays skipped. Subsampled components
//! (per-component dx/dy > 1) are supported: they are upsampled to the image
//! grid, with SYCC-declared three-component codestreams converted through
//! the BT.601 inverse (see `decode_jpx_stream`).
//!
//! PDF-specific rules (spec 8.9.5.1): a JPX stream is self-describing; the
//! dictionary `/ColorSpace` is advisory when the codestream carries its own
//! (via the JP2 header box). The decoder therefore trusts the decoded
//! component count — 1 → gray, 3 → RGB, 4 → CMYK (converted to RGB at decode
//! time through the shared calibrated path in `cmyk`) — with one exception:
//! an Indexed `/ColorSpace` reinterprets a single component as palette
//! indices, expanded through the resolved lookup table before anything
//! else. OpenJPEG has already applied any codestream-internal
//! multi-component transform before the components reach us, matching how
//! `opj_decompress` renders.

use image::DynamicImage;
use lopdf::Stream;

use super::colorspace::{DecodeColorSpace, ImageColorSpaceInfo};
use super::optional_integer;
use crate::error::AppError;

/// Decodable JPX input shape, shared by the filter gate and the decoder.
#[derive(Clone, Copy, Debug)]
pub(super) struct JpxInputShape {
    width: u32,
    height: u32,
}

/// Validate that a JPX stream uses a shape this engine can decode. Returns
/// the shape on success. Rejected: missing/oversized dimensions (the ceiling
/// matches the JPEG format limit the re-encoder enforces), nonstandard
/// `/DecodeParms`, and `/Decode` component mappings (the rewritten JPEG would
/// inherit an interpretation that no longer matches its bytes). Filter chains
/// with more than one entry are rejected by the caller.
pub(super) fn jpx_input_shape(stream: &Stream) -> Option<JpxInputShape> {
    let width = optional_integer(stream, b"Width")?;
    let height = optional_integer(stream, b"Height")?;
    // Enforce both per-edge bounds (1..=65535) and the shared pixel product
    // cap (MAX_DECODE_PIXELS) before any codestream allocation runs.
    let (width, height) = super::image_dims_within_budget(width, height)?;
    // JPXDecode defines no /DecodeParms in the PDF spec; a stream carrying
    // them is nonstandard enough to leave alone.
    if stream.dict.get(b"DecodeParms").is_ok() {
        return None;
    }
    if stream.dict.get(b"Decode").is_ok() {
        return None;
    }
    Some(JpxInputShape { width, height })
}

/// Read the authoritative `(width, height)` from a J2K codestream SIZ marker
/// (or a JP2/JPX container's `jp2c` codestream box, cross-checked against
/// `ihdr` when present) BEFORE handing bytes to OpenJPEG.
///
/// Prevents a small-dictionary stream from tricking OpenJPEG into allocating a
/// multi-gigabyte decode buffer before post-decode dimension checks can run.
pub(super) fn jpx_dimensions_from_header(data: &[u8]) -> Option<(u32, u32)> {
    // Raw J2K codestream: starts with SOC (0xFF 0x4F).
    if data.starts_with(&[0xFF, 0x4F]) {
        return parse_j2k_siz_dimensions(data);
    }

    // JP2 / JPX box container: 12-byte JPEG 2000 Signature box.
    const JP2_SIG: [u8; 12] = [
        0x00, 0x00, 0x00, 0x0C, b'j', b'P', b' ', b' ', 0x0D, 0x0A, 0x87, 0x0A,
    ];
    if !data.starts_with(&JP2_SIG) {
        return None;
    }

    let mut pos = 0usize;
    let mut ihdr_dims: Option<(u32, u32)> = None;
    let mut codestream_dims: Option<(u32, u32)> = None;
    let mut boxes_seen = 0usize;

    while pos + 8 <= data.len() {
        boxes_seen += 1;
        if boxes_seen > 4096 {
            return None;
        }
        let (box_type, payload, next_pos) = read_jp2_box(data, pos)?;
        match &box_type {
            b"jp2h" => {
                // Walk child boxes of the JP2 Header superbox for `ihdr`.
                let mut child_pos = 0usize;
                let mut child_count = 0usize;
                while child_pos + 8 <= payload.len() {
                    child_count += 1;
                    if child_count > 1024 {
                        return None;
                    }
                    let (child_type, child_payload, child_next) = read_jp2_box(payload, child_pos)?;
                    if &child_type == b"ihdr" {
                        if child_payload.len() < 10 {
                            return None;
                        }
                        let height = u32::from_be_bytes([
                            child_payload[0],
                            child_payload[1],
                            child_payload[2],
                            child_payload[3],
                        ]);
                        let width = u32::from_be_bytes([
                            child_payload[4],
                            child_payload[5],
                            child_payload[6],
                            child_payload[7],
                        ]);
                        let nc = u16::from_be_bytes([child_payload[8], child_payload[9]]);
                        if width == 0 || height == 0 || nc == 0 || nc > 4 {
                            return None;
                        }
                        ihdr_dims = Some((width, height));
                    }
                    child_pos = child_next;
                }
            }
            b"jp2c" => {
                let dims = parse_j2k_siz_dimensions(payload)?;
                codestream_dims = Some(dims);
                break;
            }
            _ => {}
        }
        pos = next_pos;
    }

    let (w, h) = codestream_dims?;
    if let Some((ihdr_w, ihdr_h)) = ihdr_dims {
        if (ihdr_w, ihdr_h) != (w, h) {
            return None;
        }
    }
    Some((w, h))
}

fn read_jp2_box(data: &[u8], pos: usize) -> Option<([u8; 4], &[u8], usize)> {
    if pos + 8 > data.len() {
        return None;
    }
    let lbox = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
    let tbox = [data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]];
    let (header_len, total_len) = match lbox {
        0 => (8usize, data.len() - pos),
        1 => {
            if pos + 16 > data.len() {
                return None;
            }
            let xlbox = u64::from_be_bytes([
                data[pos + 8],
                data[pos + 9],
                data[pos + 10],
                data[pos + 11],
                data[pos + 12],
                data[pos + 13],
                data[pos + 14],
                data[pos + 15],
            ]);
            let len = usize::try_from(xlbox).ok()?;
            if len < 16 {
                return None;
            }
            (16usize, len)
        }
        n if n >= 8 => (8usize, n as usize),
        _ => return None,
    };
    let end = pos.checked_add(total_len)?;
    if end > data.len() {
        return None;
    }
    Some((tbox, &data[pos + header_len..end], end))
}

/// Parse the SOC (0xFF4F) + SIZ (0xFF51) header of a raw J2K codestream.
fn parse_j2k_siz_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    // SOC (2 bytes) + SIZ marker (2) + Lsiz (2) + Rsiz (2) + Xsiz (4) + Ysiz (4)
    // + XOsiz (4) + YOsiz (4) + XTsiz (4) + YTsiz (4) + XTOsiz (4) + YTOsiz (4) + Csiz (2) = 42 bytes
    if data.len() < 42 || data[0] != 0xFF || data[1] != 0x4F || data[2] != 0xFF || data[3] != 0x51 {
        return None;
    }
    let lsiz = u16::from_be_bytes([data[4], data[5]]) as usize;
    if lsiz < 38 || 4 + lsiz > data.len() {
        return None;
    }
    let xsiz = u32::from_be_bytes([data[8], data[9], data[10], data[11]]);
    let ysiz = u32::from_be_bytes([data[12], data[13], data[14], data[15]]);
    let xosiz = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
    let yosiz = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
    let csiz = u16::from_be_bytes([data[40], data[41]]);
    if csiz == 0 || csiz > 4 {
        return None;
    }
    let width = xsiz.checked_sub(xosiz)?;
    let height = ysiz.checked_sub(yosiz)?;
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height))
}

/// Decode a JPX image stream into an RGB or grayscale plane. The codestream
/// may be a raw J2K codestream or a JP2 file — `from_bytes` auto-detects —
/// because both forms appear inside PDFs. Subsampled components (per-
/// component dx/dy > 1, e.g. 4:2:0 chroma) come back from OpenJPEG at their
/// own reduced grid; they are upsampled bilinearly to the image grid. For
/// those codestreams a SYCC declaration (JP2 `colr` box) switches the
/// three-component assembly through the BT.601 YCbCr inverse — proper
/// JPEG 2000 semantics, since poppler outright refuses to render
/// subsampled components ("Component has different WxH than component 0")
/// and no renderer interpretation exists to match. Non-subsampled
/// codestreams keep the historical plane semantics untouched. Four-
/// component (CMYK) codestreams come back as RGB via the shared calibrated
/// conversion, but only
/// when `allow_cmyk` is set (the compressor's opt-in gate); otherwise they
/// fail cleanly so the image keeps its original stream.
///
/// `color_space` carries the PDF-level `/ColorSpace` resolution. An Indexed
/// declaration overrides the codestream's component interpretation (spec
/// 8.9.5.1): a single component holds palette indices, which expand through
/// the resolved lookup table exactly like a raw indexed plane. Any other
/// declaration leaves the codestream authoritative, matching the historical
/// behavior.
pub(super) fn decode_jpx_stream(
    stream: &Stream,
    allow_cmyk: bool,
    color_space: Option<&ImageColorSpaceInfo>,
) -> Result<DynamicImage, AppError> {
    let shape = jpx_input_shape(stream).ok_or_else(|| {
        AppError::PdfBuild("JPX stream does not use a supported decode shape".into())
    })?;
    // Pre-decode header check: parse the authoritative codestream dimensions
    // BEFORE invoking OpenJPEG so a mismatched or oversized codestream never
    // allocates memory past our budget.
    let (header_w, header_h) = jpx_dimensions_from_header(&stream.content).ok_or_else(|| {
        AppError::PdfBuild("JPX stream header is missing valid SIZ dimensions".into())
    })?;
    if super::image_dims_within_budget(i64::from(header_w), i64::from(header_h)).is_none() {
        return Err(AppError::PdfBuild(
            "JPX codestream dimensions exceed the decode budget".into(),
        ));
    }
    if header_w != shape.width || header_h != shape.height {
        return Err(AppError::PdfBuild(
            "JPX codestream dimensions do not match the stream dictionary".into(),
        ));
    }
    let image = jpeg2k::Image::from_bytes(&stream.content).map_err(|error| {
        AppError::PdfBuild(format!("failed to decode JPX image stream: {error:?}"))
    })?;

    // The codestream is authoritative for its own geometry; a mismatch with
    // the dictionary means the stream dict cannot be trusted for the rebuild.
    if image.width() != shape.width || image.height() != shape.height {
        return Err(AppError::PdfBuild(
            "JPX codestream dimensions do not match the stream dictionary".into(),
        ));
    }

    let components = image.components();
    // Alpha channels have no faithful rewrite path here — transparency
    // belongs to /SMask. Precision above 16 bits is exotic for scanned PDFs
    // and needlessly widens the scaling math. Subsampled components are
    // handled below; their geometry is no longer a rejection.
    if components
        .iter()
        .any(|component| component.is_alpha() || !(1..=16).contains(&component.precision()))
    {
        return Err(AppError::PdfBuild(
            "JPX components use an unsupported shape (alpha or precision)".into(),
        ));
    }

    let width = shape.width;
    let height = shape.height;
    let mismatched_buffer = || AppError::PdfBuild("JPX decode produced mismatched buffer".into());

    // The PDF /ColorSpace reinterprets the samples when it declares an
    // Indexed palette: a single component carries indices, not gray levels.
    // Handle this before extracting all component planes so we never decode
    // the index plane twice, and release OpenJPEG's buffer before expansion.
    if let Some(info) = color_space {
        if let DecodeColorSpace::Indexed {
            base_channels,
            palette,
            base_icc,
        } = &info.decode
        {
            let [component] = components else {
                return Err(AppError::PdfBuild(
                    "Indexed JPX stream must carry exactly one component".into(),
                ));
            };
            if component.precision() > 8 {
                return Err(AppError::PdfBuild(
                    "Indexed JPX indices above 8 bits are unsupported".into(),
                ));
            }
            let indices = component_plane(component, width, height);
            drop(image);
            let pixels =
                super::colorspace::expand_indexed_samples(&indices, *base_channels, palette)
                    .map_err(AppError::PdfBuild)?;
            drop(indices);
            return match *base_channels {
                1 => image::GrayImage::from_raw(width, height, pixels)
                    .map(DynamicImage::ImageLuma8)
                    .ok_or_else(mismatched_buffer),
                3 => image::RgbImage::from_raw(width, height, pixels)
                    .map(DynamicImage::ImageRgb8)
                    .ok_or_else(mismatched_buffer),
                _ => super::encode::cmyk_bytes_to_rgb_image(
                    width,
                    height,
                    pixels,
                    base_icc.as_deref().map(|v| v.as_slice()),
                ),
            };
        }
    }

    let subsampled = components
        .iter()
        .any(|component| component.width() != width || component.height() != height);
    let is_sycc = subsampled && matches!(image.color_space(), jpeg2k::ColorSpace::SYCC);
    let component_count = components.len();
    let planes: Vec<Vec<u8>> = components
        .iter()
        .map(|component| component_plane(component, width, height))
        .collect();
    // Release the 4-bytes/sample OpenJPEG image buffer before interleaving or
    // color-converting the extracted u8 planes.
    drop(image);

    let mut planes_iter = planes.into_iter();
    match component_count {
        1 => {
            let gray = planes_iter
                .next()
                .expect("component_count == 1 yields one plane");
            image::GrayImage::from_raw(width, height, gray)
                .map(DynamicImage::ImageLuma8)
                .ok_or_else(mismatched_buffer)
        }
        3 => {
            let first = planes_iter.next().expect("plane 0");
            let second = planes_iter.next().expect("plane 1");
            let third = planes_iter.next().expect("plane 2");
            // SYCC only changes the interpretation of subsampled
            // codestreams; full-grid three-component planes keep the
            // historical component→RGB assembly exactly.
            let pixels = if is_sycc {
                sycc_planes_to_rgb(&first, &second, &third)
            } else {
                let mut pixels = vec![0u8; first.len() * 3];
                for (((&r, &g), &b), out) in first
                    .iter()
                    .zip(&second)
                    .zip(&third)
                    .zip(pixels.as_chunks_mut::<3>().0)
                {
                    *out = [r, g, b];
                }
                pixels
            };
            drop((first, second, third));
            image::RgbImage::from_raw(width, height, pixels)
                .map(DynamicImage::ImageRgb8)
                .ok_or_else(mismatched_buffer)
        }
        4 if allow_cmyk => {
            let cyan = planes_iter.next().expect("plane 0");
            let magenta = planes_iter.next().expect("plane 1");
            let yellow = planes_iter.next().expect("plane 2");
            let key = planes_iter.next().expect("plane 3");
            // CMYK planes convert through the shared chokepoint; JPX
            // codestreams carry no PDF-level ICC profile, so the calibrated
            // SWOP matrix applies (0 = no ink, same polarity as raw planes).
            let mut plane = vec![0u8; cyan.len() * 4];
            for ((((&c, &m), &y), &k), out) in cyan
                .iter()
                .zip(&magenta)
                .zip(&yellow)
                .zip(&key)
                .zip(plane.as_chunks_mut::<4>().0)
            {
                *out = [c, m, y, k];
            }
            drop((cyan, magenta, yellow, key));
            let pixels = super::cmyk::cmyk_samples_to_rgb(&plane, None);
            drop(plane);
            image::RgbImage::from_raw(width, height, pixels)
                .map(DynamicImage::ImageRgb8)
                .ok_or_else(mismatched_buffer)
        }
        _ => Err(AppError::PdfBuild(format!(
            "JPX codestream has an unsupported component count: {component_count}"
        ))),
    }
}

/// A component's samples at the full image grid: components at their own
/// (reduced) grid are upsampled bilinearly — the standard chroma
/// reconstruction for subsampled color components.
fn component_plane(component: &jpeg2k::ImageComponent, width: u32, height: u32) -> Vec<u8> {
    let data: Vec<u8> = component.data_u8().collect();
    if component.width() == width && component.height() == height {
        return data;
    }
    let source = image::GrayImage::from_raw(component.width(), component.height(), data)
        .expect("component buffer matches its declared grid");
    image::imageops::resize(
        &source,
        width,
        height,
        image::imageops::FilterType::Triangle,
    )
    .into_raw()
}

/// Convert full-resolution YCbCr planes (SYCC subsampled codestreams) to
/// packed RGB with the full-range BT.601 inverse — the same coefficient
/// family the JPEG paths use.
fn sycc_planes_to_rgb(luma: &[u8], cb: &[u8], cr: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(luma.len() * 3);
    for ((&y, &cb), &cr) in luma.iter().zip(cb).zip(cr) {
        let luma = f64::from(y);
        let cb = f64::from(cb) - 128.0;
        let cr = f64::from(cr) - 128.0;
        let red = luma + 1.402 * cr;
        let green = luma - 0.344_136 * cb - 0.714_136 * cr;
        let blue = luma + 1.772 * cb;
        let to_byte = |value: f64| value.clamp(0.0, 255.0).round() as u8;
        rgb.extend_from_slice(&[to_byte(red), to_byte(green), to_byte(blue)]);
    }
    rgb
}

/// Decode a JPX-encoded `/SMask`: a single-component codestream at the
/// dictionary's grid. Multi-component or alpha-carrying masks stay
/// unsupported — the PDF spec defines soft masks as luminance-only, and
/// anything else would change the mask's meaning in the rewrite.
pub(super) fn decode_smask_jpx(
    stream: &Stream,
    width: u32,
    height: u32,
) -> Option<image::GrayImage> {
    let shape = jpx_input_shape(stream)?;
    if shape.width != width || shape.height != height {
        return None;
    }
    let (header_w, header_h) = jpx_dimensions_from_header(&stream.content)?;
    if header_w != width || header_h != height {
        return None;
    }
    let image = jpeg2k::Image::from_bytes(&stream.content).ok()?;
    if image.width() != width || image.height() != height {
        return None;
    }
    let [component] = image.components() else {
        return None;
    };
    if component.is_alpha() || !(1..=16).contains(&component.precision()) {
        return None;
    }
    let plane = component_plane(component, width, height);
    drop(image);
    image::GrayImage::from_raw(width, height, plane)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{
        jpx_bilevel_reference, jpx_gray_reference, jpx_rgb_reference, jpx_sub420_reference,
        JPX_BILEVEL_HEIGHT, JPX_BILEVEL_J2K, JPX_BILEVEL_WIDTH, JPX_GRAY_J2K, JPX_PLANE_HEIGHT,
        JPX_PLANE_WIDTH, JPX_RGB_J2K, JPX_RGB_JP2, JPX_SUB420_HEIGHT, JPX_SUB420_JP2,
        JPX_SUB420_WIDTH,
    };
    use image::GenericImageView;
    use lopdf::dictionary;

    fn jpx_stream(content: &[u8], width: i64, height: i64) -> Stream {
        Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => width,
                "Height" => height,
                "Filter" => "JPXDecode",
            },
            content.to_vec(),
        )
    }

    fn fixture_dims(bilevel: bool) -> (u32, u32) {
        if bilevel {
            (JPX_BILEVEL_WIDTH, JPX_BILEVEL_HEIGHT)
        } else {
            (JPX_PLANE_WIDTH, JPX_PLANE_HEIGHT)
        }
    }

    fn fixture_stream(content: &[u8], bilevel: bool) -> Stream {
        let (width, height) = fixture_dims(bilevel);
        jpx_stream(content, i64::from(width), i64::from(height))
    }

    #[test]
    fn embedded_codestreams_decode_to_matching_planes() {
        for (name, content, bilevel, channels) in [
            ("rgb-j2k", JPX_RGB_J2K, false, 3usize),
            ("rgb-jp2", JPX_RGB_JP2, false, 3),
            ("gray-j2k", JPX_GRAY_J2K, false, 1),
            ("bilevel-j2k", JPX_BILEVEL_J2K, true, 1),
        ] {
            let stream = fixture_stream(content, bilevel);
            let plane = decode_jpx_stream(&stream, true, None)
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(
                plane.dimensions(),
                fixture_dims(bilevel),
                "{name} dimensions"
            );
            let bytes = plane.as_bytes();
            assert_eq!(
                bytes.chunks(channels).count(),
                (fixture_dims(bilevel).0 * fixture_dims(bilevel).1) as usize,
                "{name} pixel count"
            );
        }
    }

    /// The committed fixtures are lossless, so decoded planes must match the
    /// reference patterns pixel for pixel — this is the fidelity anchor for
    /// the whole JPX path (everything downstream re-encodes from these
    /// planes).
    #[test]
    fn lossless_codestreams_round_trip_exactly() {
        let rgb =
            decode_jpx_stream(&fixture_stream(JPX_RGB_J2K, false), true, None).expect("rgb j2k");
        assert_eq!(
            rgb.to_rgb8().as_raw(),
            jpx_rgb_reference().as_raw(),
            "RGB codestream must decode to the reference plane"
        );
        let rgb_jp2 =
            decode_jpx_stream(&fixture_stream(JPX_RGB_JP2, false), true, None).expect("rgb jp2");
        assert_eq!(
            rgb_jp2.to_rgb8().as_raw(),
            jpx_rgb_reference().as_raw(),
            "JP2 container must yield the same pixels as the raw codestream"
        );
        let gray =
            decode_jpx_stream(&fixture_stream(JPX_GRAY_J2K, false), true, None).expect("gray j2k");
        assert_eq!(
            gray.to_luma8().as_raw(),
            jpx_gray_reference().as_raw(),
            "grayscale codestream must decode to the reference plane"
        );
        let bilevel =
            decode_jpx_stream(&fixture_stream(JPX_BILEVEL_J2K, true), true, None).expect("bilevel");
        assert_eq!(
            bilevel.to_luma8().as_raw(),
            jpx_bilevel_reference().as_raw(),
            "bilevel codestream must decode to the reference plane"
        );
    }

    /// Subsampled 4:2:0 with neutral chroma (Cb = Cr = 128): the upsample +
    /// SYCC inverse chain must land on RGB ≡ luma at the plane level — the
    /// chroma offsets are exactly zero, so this pins the whole P2 path with
    /// no re-encode loss in the way (≤1 allows for chroma-resampler
    /// rounding on the upsampled constant planes).
    #[test]
    fn subsampled_sycc_neutral_chroma_is_identity() {
        let stream = jpx_stream(
            JPX_SUB420_JP2,
            i64::from(JPX_SUB420_WIDTH),
            i64::from(JPX_SUB420_HEIGHT),
        );
        let plane = decode_jpx_stream(&stream, true, None).expect("subsampled jp2 decodes");
        let rgb = plane.to_rgb8();
        assert_eq!(rgb.dimensions(), (JPX_SUB420_WIDTH, JPX_SUB420_HEIGHT));

        let reference = jpx_sub420_reference();
        let mut max_deviation = 0u8;
        for (pixel, luma) in rgb.pixels().zip(reference.pixels()) {
            for channel in pixel.0 {
                max_deviation = max_deviation.max(channel.abs_diff(luma.0[0]));
            }
        }
        assert!(
            max_deviation <= 1,
            "neutral-chroma SYCC must reproduce the luma (max deviation {max_deviation})"
        );
    }

    #[test]
    fn dictionary_dimension_mismatch_is_rejected() {
        let stream = jpx_stream(
            JPX_RGB_J2K,
            i64::from(JPX_PLANE_WIDTH) + 32,
            i64::from(JPX_PLANE_HEIGHT),
        );
        assert!(decode_jpx_stream(&stream, true, None).is_err());
    }

    #[test]
    fn shape_gate_rejects_hostile_dimensions_and_parms() {
        let width = i64::from(JPX_PLANE_WIDTH);
        let height = i64::from(JPX_PLANE_HEIGHT);
        assert!(jpx_input_shape(&jpx_stream(JPX_RGB_J2K, 0, height)).is_none());
        assert!(jpx_input_shape(&jpx_stream(JPX_RGB_J2K, -1, height)).is_none());
        assert!(jpx_input_shape(&jpx_stream(JPX_RGB_J2K, 65_536, height)).is_none());
        let mut with_parms = jpx_stream(JPX_RGB_J2K, width, height);
        with_parms
            .dict
            .set("DecodeParms", dictionary! { "K" => -1 });
        assert!(jpx_input_shape(&with_parms).is_none());
        let mut with_decode = jpx_stream(JPX_RGB_J2K, width, height);
        with_decode.dict.set(
            "Decode",
            vec![0.into(), 1.into(), 0.into(), 1.into(), 0.into(), 1.into()],
        );
        assert!(jpx_input_shape(&with_decode).is_none());
        // The well-formed shape passes.
        assert!(jpx_input_shape(&jpx_stream(JPX_RGB_J2K, width, height)).is_some());
    }

    #[test]
    fn shape_gate_rejects_pixel_product_over_budget_and_header_mismatch() {
        // 65535×65535 passes per-edge caps but exceeds MAX_DECODE_PIXELS.
        assert!(jpx_input_shape(&jpx_stream(JPX_RGB_J2K, 65_535, 65_535)).is_none());

        // Header pre-check extracts real dimensions from both J2K and JP2.
        assert_eq!(
            jpx_dimensions_from_header(JPX_RGB_J2K),
            Some((JPX_PLANE_WIDTH, JPX_PLANE_HEIGHT))
        );
        assert_eq!(
            jpx_dimensions_from_header(JPX_RGB_JP2),
            Some((JPX_PLANE_WIDTH, JPX_PLANE_HEIGHT))
        );

        // Forged SIZ header claiming 20000×20000 inside a 16×16 dict stream
        // must fail at the pre-decode header budget check before OpenJPEG runs.
        let mut forged_siz = vec![0u8; 45];
        forged_siz[0..4].copy_from_slice(&[0xFF, 0x4F, 0xFF, 0x51]);
        forged_siz[4..6].copy_from_slice(&41u16.to_be_bytes()); // Lsiz
        forged_siz[8..12].copy_from_slice(&20_000u32.to_be_bytes()); // Xsiz
        forged_siz[12..16].copy_from_slice(&20_000u32.to_be_bytes()); // Ysiz
        forged_siz[40..42].copy_from_slice(&3u16.to_be_bytes()); // Csiz
        let stream = jpx_stream(&forged_siz, 16, 16);
        let err = decode_jpx_stream(&stream, true, None).expect_err("must reject oversized SIZ");
        assert!(err.to_string().contains("budget"));
    }

    #[test]
    fn garbage_content_fails_cleanly() {
        let width = i64::from(JPX_PLANE_WIDTH);
        let height = i64::from(JPX_PLANE_HEIGHT);
        let stream = jpx_stream(b"not a codestream at all", width, height);
        assert!(decode_jpx_stream(&stream, true, None).is_err());
        let empty = jpx_stream(&[], width, height);
        assert!(decode_jpx_stream(&empty, true, None).is_err());
    }
}
