//! Pipeline integration tests — build real PDFs with lopdf and run them
//! through the analyze/compress pipeline end to end.
//! 管线集成测试 — 用 lopdf 构造真实 PDF，端到端运行分析/压缩管线。

use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc},
    time::Instant,
};

use image::{codecs::jpeg::JpegEncoder, DynamicImage, GenericImageView};
use lopdf::{dictionary, Document, Object, Stream, StringFormat};

use super::analyzer::{analyze_pdf_bytes_with_progress, analyze_pdf_with_progress};
use super::compressor::compress_pdf_with_progress;
use super::settings::{BilevelCodec, CompressionSettings, CompressionSettingsOverrides};
use super::target_size::compress_pdf_to_target_size;
use crate::error::AppError;
use crate::models::CompressionResponse;
use crate::testutil::{
    bilevel_scan_image, bilevel_scan_rgb_image, encode_ccitt_g3_1d, encode_ccitt_g4, encode_jpeg,
    fixture_rgb_image, luma_psnr_db, FIXTURE_SEED,
};

const FIXTURE_TEXT: &str = "Pipeline integration fixture";

// ---------------------------------------------------------------------------
// Fixture construction
// ---------------------------------------------------------------------------

/// Build a one-page PDF containing visible text, one embedded JPEG image
/// (optionally with a flate-compressed grayscale soft mask), and optionally
/// byte-identical duplicate copies of that image.
fn build_pdf_bytes_ext(
    jpeg: Vec<u8>,
    width: u32,
    height: u32,
    smask_gray: Option<Vec<u8>>,
    duplicates: usize,
) -> Vec<u8> {
    let smask_stream = smask_gray.map(|gray| {
        let mut soft_mask = Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => width as i64,
                "Height" => height as i64,
                "ColorSpace" => "DeviceGray",
                "BitsPerComponent" => 8,
            },
            gray,
        );
        let _ = soft_mask.compress();
        soft_mask
    });
    build_pdf_bytes_smask_stream(jpeg, width, height, smask_stream, duplicates)
}

/// [`build_pdf_bytes_ext`] with a fully-formed soft-mask stream (DCT- or
/// JPX-encoded masks for the decoder-path fixtures).
fn build_pdf_bytes_smask_stream(
    jpeg: Vec<u8>,
    width: u32,
    height: u32,
    smask: Option<Stream>,
    duplicates: usize,
) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let info_id = doc.add_object(dictionary! {
        "Producer" => Object::string_literal("pdf-compressor test fixture"),
    });
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });

    let smask_ref = smask.map(|stream| Object::Reference(doc.add_object(stream)));

    let mut xobjects = lopdf::Dictionary::new();
    let mut draw_ops = String::new();
    for copy in 0..=duplicates {
        let mut image_dict = dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => width as i64,
            "Height" => height as i64,
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8,
            "Filter" => "DCTDecode",
        };
        if let Some(reference) = &smask_ref {
            image_dict.set("SMask", reference.clone());
        }
        let image_id = doc.add_object(Stream::new(image_dict, jpeg.clone()));
        let name = format!("Im{copy}");
        xobjects.set(name.as_bytes().to_vec(), Object::Reference(image_id));
        draw_ops.push_str(&format!("q 400 0 0 300 72 400 cm /{name} Do Q\n"));
    }

    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! {
            "F1" => font_id,
        },
        "XObject" => xobjects,
    });
    let content = format!("{draw_ops}BT /F1 24 Tf 72 720 Td ({FIXTURE_TEXT}) Tj ET\n");
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => resources_id,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.trailer.set("Info", info_id);

    let mut bytes = Vec::new();
    doc.save_modern(&mut bytes)
        .expect("failed to save fixture PDF");
    bytes
}

fn build_pdf_bytes(jpeg: Vec<u8>, width: u32, height: u32) -> Vec<u8> {
    build_pdf_bytes_ext(jpeg, width, height, None, 0)
}

/// [`build_pdf_bytes`] with the single image declared DeviceGray — the G4
/// routing fixtures decode to a colorless plane, which is the shape the
/// bilevel codec routes since the 0.10.0 default flip (color planes keep
/// JPEG with their color).
fn build_gray_pdf_bytes(jpeg: Vec<u8>, width: u32, height: u32) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let info_id = doc.add_object(dictionary! {
        "Producer" => Object::string_literal("pdf-compressor test fixture"),
    });
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let image_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => width as i64,
            "Height" => height as i64,
            "ColorSpace" => "DeviceGray",
            "BitsPerComponent" => 8,
            "Filter" => "DCTDecode",
        },
        jpeg,
    ));
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! {
            "F1" => font_id,
        },
        "XObject" => dictionary! {
            "Im0" => Object::Reference(image_id),
        },
    });
    let content = format!(
        "q 400 0 0 300 72 400 cm /Im0 Do Q\nBT /F1 24 Tf 72 720 Td ({FIXTURE_TEXT}) Tj ET\n"
    );
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => resources_id,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.trailer.set("Info", info_id);

    let mut bytes = Vec::new();
    doc.save_modern(&mut bytes)
        .expect("failed to save fixture PDF");
    bytes
}

/// One-page PDF with the JPEG embedded as DCTDecode/DeviceCMYK — the Adobe
/// APP14 polarity probes render through this (poppler comparison).
#[cfg(feature = "cmyk-cms")]
fn build_cmyk_pdf_bytes(jpeg: Vec<u8>, width: u32, height: u32) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let info_id = doc.add_object(dictionary! {
        "Producer" => Object::string_literal("pdf-compressor test fixture"),
    });
    let pages_id = doc.new_object_id();
    let image_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => width as i64,
            "Height" => height as i64,
            "ColorSpace" => "DeviceCMYK",
            "BitsPerComponent" => 8,
            "Filter" => "DCTDecode",
        },
        jpeg,
    ));
    let resources_id = doc.add_object(dictionary! {
        "XObject" => dictionary! {
            "Im0" => Object::Reference(image_id),
        },
    });
    let content = format!("q {w} 0 0 {h} 0 0 cm /Im0 Do Q\n", w = width, h = height);
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => resources_id,
        "MediaBox" => vec![0.into(), 0.into(), (width as i64).into(), (height as i64).into()],
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    doc.trailer.set("Info", info_id);

    let mut bytes = Vec::new();
    doc.save_modern(&mut bytes)
        .expect("failed to save fixture PDF");
    bytes
}

/// Build a one-page PDF whose single embedded image is a CCITT fax stream
/// with the given `K` parameter (G4 transcode fixtures).
fn build_ccitt_pdf_bytes(g4: Vec<u8>, width: u32, height: u32, k: i64) -> Vec<u8> {
    build_ccitt_pdf_bytes_with_parms(
        g4,
        width,
        height,
        dictionary! {
            "K" => k,
            "Columns" => width as i64,
            "Rows" => height as i64,
            "BlackIs1" => true,
        },
    )
}

/// `build_ccitt_pdf_bytes` with caller-supplied `/DecodeParms` (G3 fixtures
/// vary `EndOfLine` / `EncodedByteAlign`).
fn build_ccitt_pdf_bytes_with_parms(
    g4: Vec<u8>,
    width: u32,
    height: u32,
    parms: lopdf::Dictionary,
) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let info_id = doc.add_object(dictionary! {
        "Producer" => Object::string_literal("pdf-compressor test fixture"),
    });
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });

    let image_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => width as i64,
            "Height" => height as i64,
            "ColorSpace" => "DeviceGray",
            "BitsPerComponent" => 1,
            "Filter" => "CCITTFaxDecode",
            "DecodeParms" => parms,
        },
        g4,
    ));
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! {
            "F1" => font_id,
        },
        "XObject" => dictionary! {
            "Im0" => image_id,
        },
    });
    let content = format!(
        "q 400 0 0 300 72 400 cm /Im0 Do Q\nBT /F1 24 Tf 72 720 Td ({FIXTURE_TEXT}) Tj ET\n"
    );
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => resources_id,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.trailer.set("Info", info_id);

    let mut bytes = Vec::new();
    doc.save_modern(&mut bytes)
        .expect("failed to save fixture PDF");
    bytes
}

fn write_fixture(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, bytes).expect("failed to write fixture");
    path
}

fn fresh_fixture(dir: &Path) -> PathBuf {
    let jpeg = encode_jpeg(fixture_rgb_image(1600, 1200), 95);
    write_fixture(dir, "fixture.pdf", &build_pdf_bytes(jpeg, 1600, 1200))
}

fn maximum_settings() -> CompressionSettings {
    CompressionSettings::from_sources(
        None,
        CompressionSettingsOverrides {
            preset: Some("maximum".to_string()),
            ..Default::default()
        },
    )
}

/// Maximum preset with the CMYK→RGB conversion explicitly on. Meaningful in
/// `cmyk-cms` builds (the transcode tests assert the converted path);
/// feature-off builds refuse the color conversion at the gate regardless.
fn cmyk_settings() -> CompressionSettings {
    CompressionSettings::from_sources(
        None,
        CompressionSettingsOverrides {
            preset: Some("maximum".to_string()),
            cmyk_conversion: Some(true),
            ..Default::default()
        },
    )
}

/// Maximum preset with the CMYK→RGB conversion explicitly disabled — the
/// refusal tests assert the opt-out keeps CMYK byte-for-byte in `cmyk-cms`
/// builds (feature-off builds refuse the color path at the gate regardless).
fn cmyk_opted_out_settings() -> CompressionSettings {
    CompressionSettings::from_sources(
        None,
        CompressionSettingsOverrides {
            preset: Some("maximum".to_string()),
            cmyk_conversion: Some(false),
            ..Default::default()
        },
    )
}

fn noop_cancel_flag() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

/// Pin an absolute cap at the fixture's own edge for fidelity tests: the
/// 0.9.0 percent-based preset table resamples any image by design, which
/// would mix scaling loss into (or break the dimension checks of) the
/// pixel-for-pixel transcode comparisons.
fn no_downscale(mut settings: CompressionSettings, edge: u32) -> CompressionSettings {
    settings.max_image_size_px = u16::try_from(edge.max(100)).unwrap_or(8_000);
    settings.max_image_size_percent = None;
    settings
}

fn extracted_text(path: &Path) -> String {
    Document::load(path)
        .and_then(|doc| doc.extract_text(&[1]))
        .expect("failed to extract text")
}

/// Bytes-pipeline twin of [`extracted_text`].
fn extracted_text_from_bytes(bytes: &[u8]) -> String {
    Document::load_mem(bytes)
        .and_then(|doc| doc.extract_text(&[1]))
        .expect("failed to extract text")
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn analyze_reports_expected_signals() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());

    let response = analyze_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        None,
        &noop_cancel_flag(),
        |_| {},
    )
    .expect("analysis must succeed");

    assert_eq!(response.page_count, 1);
    assert_eq!(response.image_object_count, 1);
    assert!(
        response.file_size_bytes > 10_000.0,
        "fixture should be sizable"
    );
    assert!(response.max_image_edge_px >= 1200);
}

/// Encrypt a saved fixture in place with the given passwords using lopdf's
/// standard security handler (V1/RC4).
fn encrypt_fixture(path: &Path, owner_password: &str, user_password: &str) {
    let mut document = Document::load(path).expect("load fixture for encryption");
    // The standard security handler derives its key from the file ID.
    if !document.trailer.has(b"ID") {
        document.trailer.set(
            "ID",
            Object::Array(vec![
                Object::String(vec![0x11; 16], StringFormat::Hexadecimal),
                Object::String(vec![0x22; 16], StringFormat::Hexadecimal),
            ]),
        );
    }
    let version = lopdf::EncryptionVersion::V1 {
        document: &document,
        owner_password,
        user_password,
        permissions: lopdf::Permissions::all(),
    };
    let state = lopdf::EncryptionState::try_from(version).expect("build encryption state");
    document.encrypt(&state).expect("encrypt fixture");
    document.save(path).expect("save encrypted fixture");
}

#[test]
fn encrypted_document_without_password_reports_password_required() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());
    // A real user password: lopdf's empty-password auto-decrypt on load fails,
    // the object graph stays unparsed, and the guard must ask for a password.
    encrypt_fixture(&path, "owner", "user");

    for label in ["analyze", "compress", "target-size"] {
        let result = match label {
            "analyze" => analyze_pdf_with_progress(
                path.to_str().unwrap(),
                None,
                None,
                &noop_cancel_flag(),
                |_| {},
            )
            .map(|_| ()),
            "compress" => compress_pdf_with_progress(
                path.to_str().unwrap(),
                None,
                maximum_settings(),
                noop_cancel_flag(),
                |_| {},
            )
            .map(|_| ()),
            _ => compress_pdf_to_target_size(
                path.to_str().unwrap(),
                None,
                100_000,
                maximum_settings(),
                noop_cancel_flag(),
                &mut |_| {},
            )
            .map(|_| ()),
        };
        match result {
            Err(AppError::PasswordRequired) => {}
            other => panic!("{label} must report a missing password, got {other:?}"),
        }
    }

    // No `__optimized-*.pdf` shell file may be left behind.
    let leftovers: Vec<_> = fs::read_dir(dir.path())
        .expect("read dir")
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().contains("__optimized-"))
        .collect();
    assert!(leftovers.is_empty(), "no output expected for encrypted PDF");
}

#[test]
fn encrypted_document_with_wrong_password_reports_wrong_password() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());
    encrypt_fixture(&path, "owner", "user");

    let result = compress_pdf_with_progress(
        path.to_str().unwrap(),
        Some("not-the-password"),
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    );
    match result {
        Err(AppError::WrongPassword) => {}
        other => panic!("a wrong password must be reported, got {other:?}"),
    }
}

#[test]
fn encrypted_document_with_password_compresses_to_plain_output() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());
    encrypt_fixture(&path, "owner", "open-secret");

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        Some("open-secret"),
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("the correct password must unlock the file");

    assert!(response.output_was_smaller, "image fixture must shrink");
    // Exact savings arithmetic: the response must agree with the on-disk
    // sizes it reports, to the byte and the basis point.
    let on_disk = fs::metadata(&response.output_path)
        .expect("stat output")
        .len();
    let original = fs::metadata(&path).expect("stat input").len();
    assert_eq!(response.compressed_size_bytes, on_disk as f64);
    assert_eq!(response.original_size_bytes, original as f64);
    assert_eq!(response.saved_bytes, (original - on_disk) as f64);
    assert_eq!(
        response.savings_percent,
        ((original - on_disk) as f32 / original as f32) * 100.0
    );
    let output = Document::load(&response.output_path).expect("reload output");
    assert_eq!(output.get_pages().len(), 1);
    assert!(
        !output.trailer.has(b"Encrypt"),
        "output must be written without encryption"
    );
    assert!(
        extracted_text(Path::new(&response.output_path)).contains(FIXTURE_TEXT),
        "text must survive the encrypted round-trip"
    );

    // The same flow must work through the target-size search and analysis.
    let target = compress_pdf_to_target_size(
        path.to_str().unwrap(),
        Some("open-secret"),
        300 * 1024,
        maximum_settings(),
        noop_cancel_flag(),
        &mut |_| {},
    )
    .expect("target-size search must honor the password");
    assert!(target.compressed_size_bytes > 0.0);

    let analysis = analyze_pdf_with_progress(
        path.to_str().unwrap(),
        Some("open-secret"),
        None,
        &noop_cancel_flag(),
        |_| {},
    )
    .expect("analysis must honor the password");
    assert_eq!(analysis.page_count, 1);
}

#[test]
fn owner_password_only_document_unlocks_and_compresses() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());
    // Empty user password (owner-password-only): readable without a password.
    encrypt_fixture(&path, "owner-secret", "");

    let analysis = analyze_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        None,
        &noop_cancel_flag(),
        |_| {},
    )
    .expect("owner-password-only PDF must analyze");
    assert_eq!(analysis.page_count, 1);
    assert!(analysis
        .notices
        .iter()
        .any(|notice| { notice.code == "analysis.note.encryptedUnlocked" }));

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("owner-password-only PDF must compress");

    // The output must be a plain, readable, unencrypted PDF.
    let output = Document::load(&response.output_path).expect("reload output");
    assert_eq!(output.get_pages().len(), 1);
    assert!(
        !output.trailer.has(b"Encrypt"),
        "output must not carry the /Encrypt dictionary"
    );
    assert!(response
        .notices
        .iter()
        .any(|notice| { notice.code == "compress.note.decryptedInput" }));
}

#[test]
fn luma_psnr_rejects_mismatched_and_empty_inputs() {
    // Pins both guards in the shared PSNR helper: mismatched dimensions
    // must yield None (the caller's `.expect("dimensions match")` relies on
    // it), and an empty plane must never reach the mean (divide by zero).
    let small = DynamicImage::ImageLuma8(image::GrayImage::new(4, 4));
    let large = DynamicImage::ImageLuma8(image::GrayImage::new(8, 8));
    assert_eq!(
        luma_psnr_db(&small, &large),
        None,
        "mismatched dimensions must be rejected"
    );
    let empty = DynamicImage::ImageLuma8(image::GrayImage::default());
    assert_eq!(
        luma_psnr_db(&empty, &empty),
        None,
        "empty planes must be rejected"
    );
    assert!(
        luma_psnr_db(&small, &small).is_some_and(|db| db.is_infinite()),
        "identical images are infinite PSNR"
    );
}

#[test]
fn compress_round_trip_preserves_text_and_shrinks() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());
    let original_bytes = fs::read(&path).expect("read original");
    let original_text = extracted_text(&path);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");

    let output = PathBuf::from(&response.output_path);
    assert!(output.exists(), "output file must exist");
    assert!(
        fs::metadata(&output).expect("output metadata").len() * 2 < original_bytes.len() as u64,
        "expected the noisy high-quality fixture to shrink by more than half"
    );
    assert!(response.images_recompressed >= 1);
    assert!(response.metadata_removed, "metadata strip is on by default");

    // The output must be a loadable PDF with the same page and text content.
    let reloaded = Document::load(&output).expect("output must be a valid PDF");
    assert_eq!(reloaded.get_pages().len(), 1);
    assert_eq!(original_text.trim(), extracted_text(&output).trim());

    // The original must be left untouched.
    assert_eq!(fs::read(&path).expect("re-read original"), original_bytes);
}

#[test]
fn percent_preset_adapts_the_cap_to_the_document_edge() {
    // 0.9.0 unified semantics: without an explicit pixel value, the preset
    // caps at a percentage of the document's own largest image edge — big
    // scans keep more pixels, small documents are capped tighter, and the
    // applied-profile notice reports the resolved absolute number.
    let build = |edge: u32| {
        let dir = tempfile::tempdir().expect("tempdir");
        let jpeg = encode_jpeg(fixture_rgb_image(edge, edge / 2), 90);
        let path = write_fixture(
            dir.path(),
            "percent.pdf",
            &build_pdf_bytes(jpeg, edge, edge / 2),
        );
        (dir, path)
    };

    let (_big_dir, big) = build(2000);
    let response = compress_pdf_with_progress(
        big.to_str().unwrap(),
        None,
        balanced_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    // 68% of 2000 px, rounded to hundreds → 1400.
    let notice = response
        .notices
        .iter()
        .find(|n| n.code == "compress.note.appliedProfile")
        .expect("appliedProfile notice");
    assert_eq!(
        notice.values.get("maxImageSizePx").map(String::as_str),
        Some("1400")
    );

    let (_small_dir, small) = build(800);
    let response = compress_pdf_with_progress(
        small.to_str().unwrap(),
        None,
        balanced_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    // 68% of 800 px → 500 (the same relative posture on a smaller document).
    let notice = response
        .notices
        .iter()
        .find(|n| n.code == "compress.note.appliedProfile")
        .expect("appliedProfile notice");
    assert_eq!(
        notice.values.get("maxImageSizePx").map(String::as_str),
        Some("500")
    );
}

#[test]
fn compress_survives_broken_image_stream() {
    // Regression test: one corrupt JPEG inside a PDF must degrade to a skip,
    // never fail the whole file.
    let mut jpeg = encode_jpeg(fixture_rgb_image(1600, 1200), 95);
    for byte in jpeg.iter_mut().skip(64) {
        *byte = byte.wrapping_add(0x5A);
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(
        dir.path(),
        "broken-image.pdf",
        &build_pdf_bytes(jpeg, 1600, 1200),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("a broken image stream must not fail the whole compression");

    assert!(
        response.images_skipped + response.images_recompressed >= 1,
        "the image must be either skipped or recompressed"
    );
    assert!(PathBuf::from(&response.output_path).exists());
}

#[test]
fn mutated_corpus_never_panics() {
    // Deterministic byte mutations of a valid fixture run through load +
    // compression. Ok and Err are both acceptable; panicking is not.
    let bytes = build_pdf_bytes(encode_jpeg(fixture_rgb_image(800, 600), 90), 800, 600);
    let dir = tempfile::tempdir().expect("tempdir");
    let mut rng: u32 = 0xC0FF_EE01;

    for case in 0..96u32 {
        let mut mutant = bytes.clone();
        let mutations = 1 + (rng % 8);
        for _ in 0..mutations {
            rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let index = (rng as usize) % mutant.len();
            mutant[index] = (rng >> 24) as u8;
        }

        let path = write_fixture(dir.path(), &format!("mutant-{case}.pdf"), &mutant);

        if let Ok(doc) = Document::load(&path) {
            let _ = doc.get_pages();
        }

        let _ = compress_pdf_with_progress(
            path.to_str().unwrap(),
            None,
            maximum_settings(),
            noop_cancel_flag(),
            |_| {},
        );
    }
}

// ---------------------------------------------------------------------------
// Image deduplication
// ---------------------------------------------------------------------------

#[test]
fn compress_dedupes_identical_images() {
    let jpeg = encode_jpeg(fixture_rgb_image(1600, 1200), 95);
    let bytes = build_pdf_bytes_ext(jpeg, 1600, 1200, None, 3);
    let original_text = {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = write_fixture(dir.path(), "dedupe-source.pdf", &bytes);
        extracted_text(&path)
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "dedupe.pdf", &bytes);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");

    assert_eq!(response.images_deduplicated, 3);
    assert!(response
        .notices
        .iter()
        .any(|n| n.code == "compress.note.imageDedupe"));

    let output = PathBuf::from(&response.output_path);
    let reloaded = Document::load(&output).expect("output must be a valid PDF");
    assert_eq!(reloaded.get_pages().len(), 1);
    assert_eq!(original_text.trim(), extracted_text(&output).trim());
}

/// Two pages whose content streams are separate objects with identical bytes —
/// the generic stream dedup must merge them and rewrite the /Contents edges.
#[test]
fn compress_dedupes_identical_content_streams() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! { "F1" => font_id },
    });
    let content_bytes = format!("BT /F1 24 Tf 72 720 Td ({FIXTURE_TEXT}) Tj ET\n").into_bytes();
    let mut kids = Vec::new();
    for _ in 0..2 {
        // A separate content stream object per page, byte-identical.
        let content_id = doc.add_object(Stream::new(dictionary! {}, content_bytes.clone()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => resources_id,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        });
        kids.push(Object::Reference(page_id));
    }
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => 2,
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    doc.save_modern(&mut bytes).expect("save fixture");
    let path = write_fixture(dir.path(), "content-dedupe.pdf", &bytes);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");

    assert!(
        response
            .notices
            .iter()
            .any(|n| n.code == "compress.note.streamDedupe"),
        "expected a stream dedupe notice, got {:?}",
        response.notices
    );

    let output = PathBuf::from(&response.output_path);
    let reloaded = Document::load(&output).expect("output must be a valid PDF");
    assert_eq!(reloaded.get_pages().len(), 2, "both pages must survive");
    let both_pages = reloaded
        .extract_text(&[1, 2])
        .expect("both pages must stay extractable");
    assert_eq!(
        both_pages.trim(),
        format!("{FIXTURE_TEXT}\n{FIXTURE_TEXT}").trim(),
        "both pages must keep their text"
    );
}

/// In-edge rewriting must leave no stub objects behind (an indirect object
/// whose body is a bare reference), and duplicates of an image must collapse
/// into exactly one stream object.
#[test]
fn dedupe_rewrites_references_without_leaving_stubs() {
    let jpeg = encode_jpeg(fixture_rgb_image(1600, 1200), 95);
    let bytes = build_pdf_bytes_ext(jpeg, 1600, 1200, None, 3);
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "stub-check.pdf", &bytes);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(response.images_deduplicated, 3);

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let bare_references = reloaded
        .objects
        .values()
        .filter(|object| matches!(object, Object::Reference(_)))
        .count();
    assert_eq!(bare_references, 0, "no stub objects may remain");

    let image_objects = reloaded
        .objects
        .values()
        .filter(|object| {
            matches!(
                object,
                Object::Stream(stream)
                    if matches!(stream.dict.get(b"Subtype"), Ok(Object::Name(name)) if name.as_slice() == b"Image")
            )
        })
        .count();
    assert_eq!(
        image_objects, 1,
        "all duplicates must collapse into one image"
    );
}

/// Identical images sharing one /SMask reference merge now that equivalence
/// covers full dictionaries (references to the same target stay mergeable).
#[test]
fn identical_images_with_shared_smask_merge() {
    let jpeg = encode_jpeg(fixture_rgb_image(1600, 1200), 95);
    let smask_gray = vec![128u8; 1600 * 1200];
    let bytes = build_pdf_bytes_ext(jpeg, 1600, 1200, Some(smask_gray), 1);
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "smask-dedupe.pdf", &bytes);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");

    assert_eq!(
        response.images_deduplicated, 1,
        "identical images with a shared soft mask must merge"
    );
    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    assert_eq!(reloaded.get_pages().len(), 1);
}

// ---------------------------------------------------------------------------
// Unused resource cleanup
// ---------------------------------------------------------------------------

/// One page with two fonts (F1 used, F2 unused) and two images (Im0 unused,
/// Im1 used). Returns the built bytes plus the option to attach annotations.
fn build_unused_resources_pdf(annotations: bool) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();

    let font_used = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let font_unused = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Courier",
    });

    let image_unused = {
        let jpeg = encode_jpeg(fixture_rgb_image(400, 300), 90);
        doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 400,
                "Height" => 300,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "Filter" => "DCTDecode",
            },
            jpeg,
        ))
    };
    let image_used = {
        let jpeg = encode_jpeg(fixture_rgb_image(400, 300), 90);
        doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 400,
                "Height" => 300,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "Filter" => "DCTDecode",
            },
            jpeg,
        ))
    };

    let mut page_dict = dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Resources" => dictionary! {
            "Font" => dictionary! {
                "F1" => font_used,
                "F2" => font_unused,
            },
            "XObject" => dictionary! {
                "Im0" => image_unused,
                "Im1" => image_used,
            },
        },
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
    };

    if annotations {
        let appearance = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 10.into(), 10.into()],
            },
            "0 0 10 10 re f".as_bytes().to_vec(),
        ));
        let annotation = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Square",
            "Rect" => vec![10.into(), 10.into(), 100.into(), 100.into()],
            "AP" => dictionary! { "N" => appearance },
        });
        page_dict.set("Annots", vec![Object::Reference(annotation)]);
    }

    let content = format!(
        "q 300 0 0 225 72 400 cm /Im1 Do Q\nBT /F1 24 Tf 72 720 Td ({FIXTURE_TEXT}) Tj ET\n"
    );
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    page_dict.set("Contents", content_id);
    let page_id = doc.add_object(page_dict);
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);

    let mut bytes = Vec::new();
    doc.save_modern(&mut bytes).expect("save fixture");
    bytes
}

fn page_resource_names(document: &Document, category: &[u8]) -> Vec<String> {
    let page_id = *document
        .get_pages()
        .values()
        .next()
        .expect("at least one page");
    let Object::Dictionary(page_dict) = document.objects.get(&page_id).expect("page object") else {
        panic!("page must be a dictionary");
    };
    let Ok(Object::Dictionary(category_dict)) = page_dict.get(b"Resources") else {
        panic!("page must carry resources");
    };
    let Ok(Object::Dictionary(entries)) = category_dict.get(category) else {
        panic!("category must exist: {}", String::from_utf8_lossy(category));
    };
    entries
        .iter()
        .map(|(key, _)| String::from_utf8_lossy(key).into_owned())
        .collect()
}

#[test]
fn removes_unused_font_and_xobject_entries() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(
        dir.path(),
        "unused-resources.pdf",
        &build_unused_resources_pdf(false),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");

    assert!(
        response
            .notices
            .iter()
            .any(|n| n.code == "compress.note.resourcesCleaned"),
        "expected a resource cleanup notice, got {:?}",
        response.notices
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    assert_eq!(page_resource_names(&reloaded, b"Font"), vec!["F1"]);
    assert_eq!(page_resource_names(&reloaded, b"XObject"), vec!["Im1"]);

    // The orphaned unused image must not survive in the output.
    let image_objects = reloaded
        .objects
        .values()
        .filter(|object| {
            matches!(
                object,
                Object::Stream(stream)
                    if matches!(stream.dict.get(b"Subtype"), Ok(Object::Name(name)) if name.as_slice() == b"Image")
            )
        })
        .count();
    assert_eq!(image_objects, 1, "only the used image may remain");

    assert!(
        extracted_text(Path::new(&response.output_path)).contains(FIXTURE_TEXT),
        "text must survive the cleanup"
    );
}

#[test]
fn keeps_resources_when_annotation_appearance_present() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(
        dir.path(),
        "annotated.pdf",
        &build_unused_resources_pdf(true),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    // Annotation appearance streams may fall back to the page's resources —
    // the page keeps everything, including the unused entries.
    let fonts = page_resource_names(&reloaded, b"Font");
    assert!(
        fonts.contains(&"F2".to_string()),
        "fonts stay untouched: {fonts:?}"
    );
    let xobjects = page_resource_names(&reloaded, b"XObject");
    assert!(
        xobjects.contains(&"Im0".to_string()),
        "xobjects stay untouched: {xobjects:?}"
    );
    let _ = response;
}

/// Two pages sharing one indirect /Resources object. F1/Im1 are used by
/// page 1, F2/Im0 by nobody in walkable content. With `unsafe_sibling`,
/// page 2 carries an annotation appearance stream (its resource usage is
/// unprovable) and must veto cleaning for the whole shared dictionary.
fn build_shared_resources_pdf(unsafe_sibling: bool) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();

    let font_used = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let font_unused = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Courier",
    });
    let image_used = {
        let jpeg = encode_jpeg(fixture_rgb_image(400, 300), 90);
        doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 400,
                "Height" => 300,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "Filter" => "DCTDecode",
            },
            jpeg,
        ))
    };
    let image_unused = {
        let jpeg = encode_jpeg(fixture_rgb_image(400, 300), 90);
        doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 400,
                "Height" => 300,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "Filter" => "DCTDecode",
            },
            jpeg,
        ))
    };

    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! {
            "F1" => font_used,
            "F2" => font_unused,
        },
        "XObject" => dictionary! {
            "Im0" => image_unused,
            "Im1" => image_used,
        },
    });

    let content1 = format!(
        "q 300 0 0 225 72 400 cm /Im1 Do Q\nBT /F1 24 Tf 72 720 Td ({FIXTURE_TEXT}) Tj ET\n"
    );
    let content1_id = doc.add_object(Stream::new(dictionary! {}, content1.into_bytes()));
    let page1_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content1_id,
        "Resources" => Object::Reference(resources_id),
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
    });

    let mut page2_dict = dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Resources" => Object::Reference(resources_id),
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
    };
    if unsafe_sibling {
        let appearance = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 10.into(), 10.into()],
            },
            "0 0 10 10 re f".as_bytes().to_vec(),
        ));
        let annotation = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Square",
            "Rect" => vec![10.into(), 10.into(), 100.into(), 100.into()],
            "AP" => dictionary! { "N" => appearance },
        });
        page2_dict.set("Annots", vec![Object::Reference(annotation)]);
    }
    let content2_id = doc.add_object(Stream::new(dictionary! {}, b"0 0 m\n".to_vec()));
    page2_dict.set("Contents", content2_id);
    let page2_id = doc.add_object(page2_dict);

    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page1_id), Object::Reference(page2_id)],
            "Count" => 2,
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);

    let mut bytes = Vec::new();
    doc.save_modern(&mut bytes).expect("save fixture");
    bytes
}

/// Entry names of one category in the first page's resources, following an
/// indirect /Resources reference when present.
fn shared_resource_names(document: &Document, category: &[u8]) -> Vec<String> {
    let page_id = *document
        .get_pages()
        .values()
        .next()
        .expect("at least one page");
    let Object::Dictionary(page_dict) = document.objects.get(&page_id).expect("page object") else {
        panic!("page must be a dictionary");
    };
    let resources_dict = match page_dict.get(b"Resources") {
        Ok(Object::Reference(resources_id)) => match document.objects.get(resources_id) {
            Some(Object::Dictionary(dict)) => dict,
            _ => panic!("shared resources must be a dictionary"),
        },
        Ok(Object::Dictionary(dict)) => dict,
        _ => panic!("page must carry resources"),
    };
    let Ok(Object::Dictionary(entries)) = resources_dict.get(category) else {
        panic!("category must exist: {}", String::from_utf8_lossy(category));
    };
    entries
        .iter()
        .map(|(key, _)| String::from_utf8_lossy(key).into_owned())
        .collect()
}

#[test]
fn unsafe_sibling_vetoes_shared_resources_cleanup() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(
        dir.path(),
        "shared-unsafe.pdf",
        &build_shared_resources_pdf(true),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    // Page 2's annotation appearance may fall back to the shared resources —
    // the whole dictionary keeps every entry, including the unused ones.
    let fonts = shared_resource_names(&reloaded, b"Font");
    assert!(
        fonts.contains(&"F2".to_string()),
        "shared fonts stay untouched: {fonts:?}"
    );
    let xobjects = shared_resource_names(&reloaded, b"XObject");
    assert!(
        xobjects.contains(&"Im0".to_string()),
        "shared xobjects stay untouched: {xobjects:?}"
    );
    let _ = response;
}

#[test]
fn all_safe_siblings_still_clean_shared_resources() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(
        dir.path(),
        "shared-safe.pdf",
        &build_shared_resources_pdf(false),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    // Both pages are provably safe — the veto must not overreach.
    assert_eq!(shared_resource_names(&reloaded, b"Font"), vec!["F1"]);
    assert_eq!(shared_resource_names(&reloaded, b"XObject"), vec!["Im1"]);
    let _ = response;
}

// ---------------------------------------------------------------------------
// Font subsetting
// ---------------------------------------------------------------------------

#[cfg(feature = "subset-fonts")]
fn subset_settings() -> CompressionSettings {
    CompressionSettings::from_sources(
        None,
        CompressionSettingsOverrides {
            preset: Some("maximum".to_string()),
            subset_fonts: Some(true),
            ..Default::default()
        },
    )
}

#[cfg(feature = "subset-fonts")]
#[test]
fn subsets_cid_truetype_font_to_used_glyphs() {
    use crate::testutil::{
        build_type0_pdf_bytes, TEST_FONT, TEST_FONT_GID_A, TEST_FONT_GID_D, TEST_FONT_GID_F,
        TEST_FONT_GID_P,
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "type0.pdf", &build_type0_pdf_bytes());

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        subset_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");

    assert!(
        response
            .notices
            .iter()
            .any(|n| n.code == "compress.note.fontsSubsetted"),
        "expected a font subsetting notice, got {:?}",
        response.notices
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");

    // FontFile2 must be much smaller and still carry a valid TrueType header.
    let mut font_file_len = 0usize;
    let mut descendant: Option<&lopdf::Dictionary> = None;
    for object in reloaded.objects.values() {
        match object {
            Object::Stream(stream) if stream.dict.get(b"Length1").is_ok() => {
                let program = stream.get_plain_content().unwrap_or_default();
                font_file_len = program.len();
                assert!(
                    program.len() < TEST_FONT.len() / 2,
                    "subset must be far smaller: {} vs {}",
                    program.len(),
                    TEST_FONT.len()
                );
                assert_eq!(&program[..4], b"\x00\x01\x00\x00", "still a TrueType file");
            }
            Object::Dictionary(dict) if matches!(dict.get(b"Subtype"), Ok(Object::Name(sub)) if sub.as_slice() == b"CIDFontType2") =>
            {
                descendant = Some(dict);
            }
            _ => {}
        }
    }
    assert!(font_file_len > 0, "FontFile2 must survive");

    // CIDToGIDMap bridges the unchanged CIDs to the new numbering.
    let descendant = descendant.expect("descendant CIDFont must survive");
    let map_id = match descendant.get(b"CIDToGIDMap") {
        Ok(Object::Reference(map_id)) => *map_id,
        other => panic!("expected a CIDToGIDMap stream, got {other:?}"),
    };
    let Object::Stream(map_stream) = reloaded.objects.get(&map_id).expect("map object") else {
        panic!("CIDToGIDMap must be a stream");
    };
    let cid_to_gid_map = map_stream.get_plain_content().expect("map content");
    let gid_at = |cid: u16| {
        let offset = cid as usize * 2;
        u16::from_be_bytes([cid_to_gid_map[offset], cid_to_gid_map[offset + 1]])
    };
    let new_gid_p = gid_at(TEST_FONT_GID_P);
    let new_gid_d = gid_at(TEST_FONT_GID_D);
    let new_gid_f = gid_at(TEST_FONT_GID_F);
    assert_ne!(new_gid_p, 0, "used CID must map to a real glyph");
    assert_ne!(new_gid_d, 0);
    assert_ne!(new_gid_f, 0);
    // An unused CID (A = 19) must not map anywhere.
    assert_eq!(gid_at(TEST_FONT_GID_A), 0);

    // /W stays keyed by the original CIDs — widths are CID-level data
    // (ISO 32000, table 115) and the content stream's CIDs are unchanged.
    let Ok(Object::Array(widths)) = descendant.get(b"W") else {
        panic!("W array must survive");
    };
    let mut width_for = std::collections::HashMap::new();
    let mut index = 0;
    while index + 1 < widths.len() {
        if let (Object::Integer(cid), Object::Array(values)) = (&widths[index], &widths[index + 1])
        {
            if let Some(Object::Integer(width)) = values.first() {
                width_for.insert(*cid, *width);
            }
        }
        index += 2;
    }
    assert_eq!(
        width_for.get(&i64::from(TEST_FONT_GID_P)),
        Some(&650),
        "P keeps 650 under its original CID"
    );
    assert_eq!(
        width_for.get(&i64::from(TEST_FONT_GID_D)),
        Some(&700),
        "D keeps 700 under its original CID"
    );
    assert_eq!(
        width_for.get(&i64::from(TEST_FONT_GID_F)),
        Some(&600),
        "F keeps 600 under its original CID"
    );

    // The page content must be untouched — the original CID bytes still there.
    let page_id = *reloaded.get_pages().values().next().expect("page");
    let content = reloaded
        .get_and_decode_page_content(page_id)
        .expect("content decodes");
    let text_operands: Vec<String> = content
        .operations
        .iter()
        .flat_map(|operation| {
            operation
                .operands
                .iter()
                .filter_map(|operand| match operand {
                    Object::String(bytes, _) => Some(bytes.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
        .flat_map(|bytes| {
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| format!("{:02x}{:02x}", pair[0], pair[1]))
                .collect::<Vec<_>>()
        })
        .collect();
    assert!(
        text_operands.contains(&"0022".to_string())
            && text_operands.contains(&"0016".to_string())
            && text_operands.contains(&"0018".to_string()),
        "content CIDs unchanged: {text_operands:?}"
    );
}

#[cfg(feature = "subset-fonts")]
#[test]
fn subset_fonts_off_keeps_font_program_unchanged() {
    use crate::testutil::{build_type0_pdf_bytes, TEST_FONT};

    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "type0-off.pdf", &build_type0_pdf_bytes());

    let settings = CompressionSettings::from_sources(
        None,
        CompressionSettingsOverrides {
            preset: Some("maximum".to_string()),
            // The 0.9.0 preset table enables subsetting for maximum by
            // default; this test pins the explicit opt-out path.
            subset_fonts: Some(false),
            ..Default::default()
        },
    );
    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        settings,
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(!response
        .notices
        .iter()
        .any(|n| n.code == "compress.note.fontsSubsetted"));

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    for object in reloaded.objects.values() {
        if let Object::Stream(stream) = object {
            if stream.dict.get(b"Length1").is_ok() {
                let program = stream.get_plain_content().unwrap_or_default();
                assert_eq!(
                    program.as_slice(),
                    TEST_FONT,
                    "font program must be untouched"
                );
            }
        }
    }
}

/// Load the Type0 fixture into a Document for surgical mutation, then save.
#[cfg(feature = "subset-fonts")]
fn mutate_type0_fixture(mutate: impl FnOnce(&mut Document)) -> Vec<u8> {
    use crate::testutil::build_type0_pdf_bytes;

    let mut doc = Document::load_mem(&build_type0_pdf_bytes()).expect("fixture loads");
    mutate(&mut doc);
    let mut bytes = Vec::new();
    doc.save_modern(&mut bytes).expect("save mutated fixture");
    bytes
}

/// (page id, shared resources id, content stream id) of the Type0 fixture.
#[cfg(feature = "subset-fonts")]
fn type0_fixture_ids(doc: &Document) -> (lopdf::ObjectId, lopdf::ObjectId, lopdf::ObjectId) {
    let page_id = *doc.get_pages().values().next().expect("page");
    let Some(Object::Dictionary(page_dict)) = doc.objects.get(&page_id) else {
        panic!("page dict")
    };
    let Ok(Object::Reference(resources_id)) = page_dict.get(b"Resources") else {
        panic!("resources reference")
    };
    let Ok(Object::Reference(content_id)) = page_dict.get(b"Contents") else {
        panic!("contents reference")
    };
    (page_id, *resources_id, *content_id)
}

/// Compress the mutated fixture and assert the font program survived
/// byte-identical with no subsetting notice.
#[cfg(feature = "subset-fonts")]
fn assert_subsetting_aborted(dir: &Path, name: &str, bytes: &[u8]) {
    use crate::testutil::TEST_FONT;

    let path = write_fixture(dir, name, bytes);
    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        subset_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(
        !response
            .notices
            .iter()
            .any(|n| n.code == "compress.note.fontsSubsetted"),
        "no font may be subsetted: {:?}",
        response.notices
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let mut programs = 0;
    for object in reloaded.objects.values() {
        if let Object::Stream(stream) = object {
            if stream.dict.get(b"Length1").is_ok() {
                programs += 1;
                let program = stream.get_plain_content().unwrap_or_default();
                assert_eq!(
                    program.as_slice(),
                    TEST_FONT,
                    "font program must be untouched"
                );
            }
        }
    }
    assert!(programs > 0, "FontFile2 must survive");
}

#[cfg(feature = "subset-fonts")]
#[test]
fn annotation_appearance_stream_aborts_font_subsetting() {
    let bytes = mutate_type0_fixture(|doc| {
        let annotation_id = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "Rect" => vec![0.into(), 0.into(), 10.into(), 10.into()],
            "AP" => dictionary! {},
        });
        let (page_id, _, _) = type0_fixture_ids(doc);
        let Some(Object::Dictionary(page_dict)) = doc.objects.get_mut(&page_id) else {
            panic!("page dict")
        };
        page_dict.set("Annots", vec![Object::Reference(annotation_id)]);
    });

    let dir = tempfile::tempdir().expect("tempdir");
    assert_subsetting_aborted(dir.path(), "type0-ap.pdf", &bytes);
}

#[cfg(feature = "subset-fonts")]
#[test]
fn full_cid_range_draw_skips_subsetting_instead_of_panicking() {
    // Draw every possible 2-byte CID through the Identity mapping: the
    // remapper's u16 counter overflows at the 65536th distinct glyph id,
    // which used to panic inside subsetter (`remapper was overflowed`) and
    // kill the whole compression run. The count guard must abort subsetting
    // for this program and leave the font untouched.
    let bytes = mutate_type0_fixture(|doc| {
        let (_, _, content_id) = type0_fixture_ids(doc);
        let mut hex = String::with_capacity(65_536 * 4);
        for cid in 0..=u16::MAX {
            use std::fmt::Write as _;
            let _ = write!(hex, "{cid:04X}");
        }
        let content = format!("BT /F1 24 Tf 72 720 Td <{hex}> Tj ET\n");
        let Some(Object::Stream(stream)) = doc.objects.get_mut(&content_id) else {
            panic!("content stream");
        };
        stream.set_content(content.into_bytes());
    });

    let dir = tempfile::tempdir().expect("tempdir");
    assert_subsetting_aborted(dir.path(), "type0-full-cid-range.pdf", &bytes);
}

#[cfg(feature = "subset-fonts")]
#[test]
fn type3_font_aborts_font_subsetting() {
    let bytes = mutate_type0_fixture(|doc| {
        let type3_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type3",
            "Name" => "T3",
            "FontBBox" => vec![0.into(), 0.into(), 10.into(), 10.into()],
            "FontMatrix" => vec![0.001.into(), 0.into(), 0.into(), 0.001.into(), 0.into(), 0.into()],
            "CharProcs" => dictionary! {},
            "Encoding" => dictionary! {
                "Type" => "Encoding",
                "Differences" => Vec::<Object>::new(),
            },
            "FirstChar" => 0,
            "LastChar" => 0,
            "Widths" => Vec::<Object>::new(),
        });
        let (_, resources_id, content_id) = type0_fixture_ids(doc);
        let Some(Object::Dictionary(resources)) = doc.objects.get_mut(&resources_id) else {
            panic!("resources dict")
        };
        let Ok(Object::Dictionary(fonts)) = resources.get_mut(b"Font") else {
            panic!("font category")
        };
        fonts.set("T3", Object::Reference(type3_id));
        let Some(Object::Stream(content)) = doc.objects.get_mut(&content_id) else {
            panic!("content stream")
        };
        // A Type3 selection anywhere — its glyph procedures are a content
        // context the CID collector never walks.
        content.set_content(b"BT /F1 24 Tf 72 720 Td <00220016> Tj /T3 9 Tf ET\n".to_vec());
    });

    let dir = tempfile::tempdir().expect("tempdir");
    assert_subsetting_aborted(dir.path(), "type0-type3.pdf", &bytes);
}

#[cfg(feature = "subset-fonts")]
#[test]
fn font_program_shared_with_simple_font_aborts_subsetting() {
    let bytes = mutate_type0_fixture(|doc| {
        let font_file_id = doc
            .objects
            .iter()
            .find_map(|(id, object)| match object {
                Object::Stream(stream) if stream.dict.get(b"Length1").is_ok() => Some(*id),
                _ => None,
            })
            .expect("font file");
        let descriptor_id = doc.add_object(dictionary! {
            "Type" => "FontDescriptor",
            "FontName" => "TestFontSimple",
            "Flags" => 4,
            "FontBBox" => vec![0.into(), 0.into(), 1200.into(), 900.into()],
            "ItalicAngle" => 0,
            "Ascent" => 900,
            "Descent" => Object::Integer(-200),
            "CapHeight" => 700,
            "StemV" => 80,
            "FontFile2" => font_file_id,
        });
        // A simple (non-CID) TrueType font embedding the very same program —
        // the subsetter strips cmap, which would break this consumer.
        let simple_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "TrueType",
            "BaseFont" => "TestFontSimple",
            "Encoding" => "WinAnsiEncoding",
            "FirstChar" => 32,
            "LastChar" => 255,
            "Widths" => Vec::<Object>::new(),
            "FontDescriptor" => descriptor_id,
        });
        let (_, resources_id, _) = type0_fixture_ids(doc);
        let Some(Object::Dictionary(resources)) = doc.objects.get_mut(&resources_id) else {
            panic!("resources dict")
        };
        let Ok(Object::Dictionary(fonts)) = resources.get_mut(b"Font") else {
            panic!("font category")
        };
        fonts.set("F9", Object::Reference(simple_id));
    });

    let dir = tempfile::tempdir().expect("tempdir");
    assert_subsetting_aborted(dir.path(), "type0-shared-program.pdf", &bytes);
}

// ---------------------------------------------------------------------------
// CFF (CIDFontType0) subsetting
// ---------------------------------------------------------------------------

#[cfg(feature = "subset-fonts")]
fn sole_font_file3(document: &Document) -> (lopdf::ObjectId, &Stream) {
    document
        .objects
        .iter()
        .find_map(|(id, object)| match object {
            Object::Stream(stream) if stream.dict.get(b"Subtype").is_ok() => Some((*id, stream)),
            _ => None,
        })
        .expect("FontFile3 stream must survive")
}

#[cfg(feature = "subset-fonts")]
#[test]
fn subsets_cid_cff_font_to_used_glyphs() {
    use crate::testutil::{
        build_type0_cff_pdf_bytes, TEST_CFF_CID_A, TEST_CFF_CID_CE, TEST_CFF_CID_D, TEST_CFF_CID_F,
        TEST_CFF_CID_P, TEST_CFF_CID_SHI, TEST_CFF_CID_SUO, TEST_CFF_CID_YA, TEST_CFF_FONT,
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "type0-cff.pdf", &build_type0_cff_pdf_bytes());

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        subset_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(
        response
            .notices
            .iter()
            .any(|n| n.code == "compress.note.fontsSubsetted"),
        "expected a font subsetting notice, got {:?}",
        response.notices
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let (_, font_file) = sole_font_file3(&reloaded);
    assert!(
        matches!(font_file.dict.get(b"Subtype"), Ok(Object::Name(sub)) if sub.as_slice() == b"CIDFontType0C"),
        "rewritten program must be declared bare CIDFontType0C, got {:?}",
        font_file.dict.get(b"Subtype")
    );
    let program = font_file.get_plain_content().expect("program bytes");
    assert!(
        program.len() < TEST_CFF_FONT.len(),
        "subset must shrink the program"
    );

    // The bridged charset hands the kept glyphs their original CIDs back:
    // every drawn CID must resolve, and the embedded-but-undrawn CID must not.
    let parsed = super::cff::CffFont::parse(&program).expect("subset program must parse");
    assert!(parsed.is_cid_keyed());
    let cids = parsed.cids_by_gid().expect("bridged charset must parse");
    for used in [
        TEST_CFF_CID_P,
        TEST_CFF_CID_D,
        TEST_CFF_CID_F,
        TEST_CFF_CID_YA,
        TEST_CFF_CID_SUO,
        TEST_CFF_CID_CE,
        TEST_CFF_CID_SHI,
    ] {
        assert!(cids.contains(&used), "CID {used} must stay reachable");
    }
    assert!(!cids.contains(&TEST_CFF_CID_A), "undrawn CID must be gone");

    // The descendant keeps its CID-level data untouched — no CIDToGIDMap
    // exists for CIDFontType0, and /W stays keyed by the original CIDs.
    let descendant = reloaded
        .objects
        .values()
        .find_map(|object| match object {
            Object::Dictionary(dict)
                if matches!(dict.get(b"Subtype"), Ok(Object::Name(sub)) if sub.as_slice() == b"CIDFontType0") =>
            {
                Some(dict)
            }
            _ => None,
        })
        .expect("descendant CIDFontType0 must survive");
    assert!(
        descendant.get(b"CIDToGIDMap").is_err(),
        "CIDFontType0 must not gain a CIDToGIDMap"
    );
    let Ok(Object::Array(widths)) = descendant.get(b"W") else {
        panic!("W array must survive");
    };
    assert_eq!(widths.len(), 6, "W entries must stay untouched");
    assert_eq!(widths[0], Object::Integer(i64::from(TEST_CFF_CID_P)));

    // The content stream's CIDs are untouched — zero-rewrite is the design.
    let content_bytes = reloaded
        .objects
        .values()
        .find_map(|object| match object {
            Object::Stream(stream) => {
                let plain = stream.get_plain_content().ok()?;
                plain.starts_with(b"BT /F1").then_some(plain)
            }
            _ => None,
        })
        .expect("page content stream must survive");
    let expected_hex = format!(
        "<{:04X}{:04X}{:04X}{:04X}{:04X}{:04X}{:04X}{:04X}>",
        TEST_CFF_CID_P,
        TEST_CFF_CID_D,
        TEST_CFF_CID_F,
        TEST_CFF_CID_YA,
        TEST_CFF_CID_SUO,
        TEST_CFF_CID_CE,
        TEST_CFF_CID_SHI,
        TEST_CFF_CID_SHI,
    );
    assert!(
        String::from_utf8_lossy(&content_bytes).contains(&expected_hex),
        "content CIDs must be byte-identical"
    );
}

#[cfg(feature = "subset-fonts")]
#[test]
fn subsets_opentype_wrapped_cff_font() {
    use crate::testutil::{build_type0_cff_pdf_bytes_ext, TEST_CFF_FONT_OTF};

    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(
        dir.path(),
        "type0-cff-otf.pdf",
        &build_type0_cff_pdf_bytes_ext(TEST_CFF_FONT_OTF, b"OpenType"),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        subset_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let (_, font_file) = sole_font_file3(&reloaded);
    assert!(
        matches!(font_file.dict.get(b"Subtype"), Ok(Object::Name(sub)) if sub.as_slice() == b"CIDFontType0C"),
        "OpenType input must re-embed as bare CIDFontType0C"
    );
    let program = font_file.get_plain_content().expect("program bytes");
    assert!(program.len() < TEST_CFF_FONT_OTF.len(), "must shrink");
    assert!(
        super::cff::CffFont::parse(&program).is_some_and(|font| font.cids_by_gid().is_some()),
        "rewritten program must stay a parseable CID-keyed CFF"
    );
    let _ = response;
}

#[cfg(feature = "subset-fonts")]
#[test]
fn malformed_cff_program_stays_untouched() {
    use crate::testutil::build_type0_cff_pdf_bytes_ext;

    // A large compressible-but-unparseable program: big enough that the run
    // still writes an output (stream compression wins), bogus enough that
    // the CFF parser must refuse it.
    let garbage = vec![b'A'; 200_000];
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(
        dir.path(),
        "type0-cff-garbage.pdf",
        &build_type0_cff_pdf_bytes_ext(&garbage, b"CIDFontType0C"),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        subset_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let (_, font_file) = sole_font_file3(&reloaded);
    assert_eq!(
        font_file.get_plain_content().expect("bytes"),
        garbage,
        "an unparseable program must survive byte-identically"
    );
    let _ = response;
}

#[cfg(feature = "subset-fonts")]
#[test]
fn cff_cid_unknown_to_charset_aborts_subsetting() {
    use crate::testutil::{build_type0_cff_pdf_bytes, TEST_CFF_FONT};

    // Rewrite the drawn string to a CID the charset cannot resolve — the
    // original program must stay so that CID keeps rendering.
    let mut doc = Document::load_mem(&build_type0_cff_pdf_bytes()).expect("fixture loads");
    for object in doc.objects.values_mut() {
        if let Object::Stream(stream) = object {
            if stream.dict.get(b"Length").is_ok() && stream.dict.get(b"Subtype").is_err() {
                let plain = stream.get_plain_content().unwrap_or_default();
                if plain.starts_with(b"BT /F1") {
                    stream.set_content(b"BT /F1 24 Tf 72 720 Td <EA60> Tj ET\n".to_vec());
                }
            }
        }
    }
    let mut bytes = Vec::new();
    doc.save_modern(&mut bytes).expect("save mutated fixture");

    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "type0-cff-unknown-cid.pdf", &bytes);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        subset_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(
        !response
            .notices
            .iter()
            .any(|n| n.code == "compress.note.fontsSubsetted"),
        "a font with an unresolvable CID must not be subset"
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let (_, font_file) = sole_font_file3(&reloaded);
    assert_eq!(
        font_file.get_plain_content().expect("bytes"),
        TEST_CFF_FONT,
        "the original program must survive byte-identically"
    );
}

/// Render the fixture before and after subsetting with poppler and compare
/// the rasters — the strongest available check that the bridged charset
/// really selects the same glyphs. Best-effort: skipped when `pdftoppm` is
/// not installed (CI images carry poppler-utils).
#[cfg(feature = "subset-fonts")]
#[test]
fn cff_subset_renders_identically() {
    use crate::testutil::build_type0_cff_pdf_bytes;

    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(
        dir.path(),
        "type0-cff-render.pdf",
        &build_type0_cff_pdf_bytes(),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        subset_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    if !response
        .notices
        .iter()
        .any(|n| n.code == "compress.note.fontsSubsetted")
    {
        panic!("expected the font to be subset");
    }

    let render = |pdf: &Path, prefix: &str| -> Option<Vec<u8>> {
        crate::testutil::render_poppler_png(
            pdf,
            &dir.path().join(prefix),
            &["-r", "120", "-png"],
            &dir.path().join(format!("{prefix}-1.png")),
        )
    };

    let (Some(before), Some(after)) = (
        render(&path, "before"),
        render(Path::new(&response.output_path), "after"),
    ) else {
        eprintln!("raster check skipped");
        return;
    };

    let before = image::load_from_memory(&before).expect("raster decodes");
    let after = image::load_from_memory(&after).expect("raster decodes");
    assert_eq!(before.dimensions(), after.dimensions(), "page geometry");
    let psnr = luma_psnr_db(&before, &after).expect("dimensions match");
    assert!(
        psnr >= 40.0,
        "subsetting must not change the rendered glyphs (PSNR {psnr:.2} dB)"
    );
}

// ---------------------------------------------------------------------------
// Color-space support (ICC / Indexed / aliases)
// ---------------------------------------------------------------------------

/// How the fixture's single raw image declares its color space.
enum ColorSpaceFixture {
    /// Image dict carries `[/ICCBased <icc stream>]`; the profile stream is
    /// created with the given `/N` and content — the 4-byte dummy by
    /// default, or real profile bytes for CMYK fidelity fixtures.
    DirectIcc { n: i64, profile: Option<Vec<u8>> },
    /// Image dict carries `[/Indexed <base> <hival> <lookup string>]`.
    DirectIndexed { base: Object, hival: i64 },
    /// Image dict carries the plain name `/CS0`; the page resources map
    /// `/CS0` to an `[/ICCBased …]` array with the given `/N`.
    AliasIcc { n: i64 },
    /// Image dict carries a plain device name (`DeviceGray`, `DeviceCMYK`, …).
    DirectName { name: Object },
}

/// One page with a single flate-compressed raw image using the given color
/// space shape. Pixels are a smooth gradient so the source stays compact.
fn build_color_space_pdf(
    fixture: ColorSpaceFixture,
    width: u32,
    height: u32,
    bits_per_component: i64,
    pixels: Vec<u8>,
) -> Vec<u8> {
    build_color_space_pdf_ex(fixture, width, height, bits_per_component, pixels, false)
}

/// [`build_color_space_pdf`] with a `DCTDecode` twist: `content` is raw JPEG
/// bytes and the stream is stored uncompressed (the JPEG payload is its own
/// compression).
#[allow(clippy::too_many_arguments)]
fn build_color_space_pdf_ex(
    fixture: ColorSpaceFixture,
    width: u32,
    height: u32,
    bits_per_component: i64,
    content: Vec<u8>,
    dct: bool,
) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let info_id = doc.add_object(dictionary! {
        "Producer" => Object::string_literal("pdf-compressor test fixture"),
    });
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });

    // Palette for indexed fixtures: a smooth ramp, 4 channels per entry for
    // a CMYK base and 3 for everything else.
    let indexed_channels: usize = match &fixture {
        ColorSpaceFixture::DirectIndexed {
            base: Object::Name(name),
            ..
        } if name.as_slice() == b"DeviceCMYK" => 4,
        ColorSpaceFixture::DirectIndexed { .. } => 3,
        _ => 3,
    };
    let palette: Vec<u8> = match &fixture {
        ColorSpaceFixture::DirectIndexed { hival, .. } => (0..=*hival as u8)
            .flat_map(|index| {
                let ramp = (index as u32 * 255 / 255) as u8;
                if indexed_channels == 4 {
                    vec![ramp, 255 - ramp, (ramp / 2) + 64, (255 - ramp) / 2]
                } else {
                    vec![ramp, 255 - ramp, (ramp / 2) + 64]
                }
            })
            .collect(),
        _ => Vec::new(),
    };

    let mut alias_entry: Option<Object> = None;
    let color_space_value: Object = match fixture {
        ColorSpaceFixture::DirectIcc { n, profile } => {
            let bytes = profile.unwrap_or_else(|| vec![0x01, 0x02, 0x03, 0x04]);
            let icc_id = doc.add_object(Stream::new(
                dictionary! { "N" => n, "Length" => bytes.len() as i64 },
                bytes,
            ));
            Object::Array(vec![
                Object::Name(b"ICCBased".to_vec()),
                Object::Reference(icc_id),
            ])
        }
        ColorSpaceFixture::AliasIcc { n } => {
            let icc_id = doc.add_object(Stream::new(
                dictionary! { "N" => n, "Length" => 4 },
                vec![0x01, 0x02, 0x03, 0x04],
            ));
            let array = Object::Array(vec![
                Object::Name(b"ICCBased".to_vec()),
                Object::Reference(icc_id),
            ]);
            alias_entry = Some(array);
            Object::Name(b"CS0".to_vec())
        }
        ColorSpaceFixture::DirectIndexed { base, hival } => Object::Array(vec![
            Object::Name(b"Indexed".to_vec()),
            base,
            Object::Integer(hival),
            Object::String(palette, StringFormat::Literal),
        ]),
        ColorSpaceFixture::DirectName { name } => name,
    };

    let mut image_stream = Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => width as i64,
            "Height" => height as i64,
            "ColorSpace" => color_space_value,
            "BitsPerComponent" => bits_per_component,
        },
        content,
    );
    if dct {
        image_stream
            .dict
            .set("Filter", Object::Name(b"DCTDecode".to_vec()));
    } else {
        let _ = image_stream.compress();
    }
    let image_id = doc.add_object(image_stream);

    let mut resources = dictionary! {
        "Font" => dictionary! { "F1" => font_id },
        "XObject" => dictionary! { "Im0" => image_id },
    };
    if let Some(alias) = alias_entry {
        resources.set("ColorSpace", dictionary! { "CS0" => alias });
    }
    let resources_id = doc.add_object(resources);
    let content = format!(
        "q 400 0 0 300 72 400 cm /Im0 Do Q\nBT /F1 24 Tf 72 720 Td ({FIXTURE_TEXT}) Tj ET\n"
    );
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => resources_id,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.trailer.set("Info", info_id);

    let mut bytes = Vec::new();
    doc.save_modern(&mut bytes).expect("save fixture");
    bytes
}

/// The single image stream of a reloaded document.
fn sole_image_stream(document: &Document) -> &Stream {
    document
        .objects
        .values()
        .find_map(|object| match object {
            Object::Stream(stream)
                if matches!(stream.dict.get(b"Subtype"), Ok(Object::Name(name)) if name.as_slice() == b"Image") =>
            {
                Some(stream)
            }
            _ => None,
        })
        .expect("exactly one image stream")
}

#[test]
fn icc_rgb_raw_image_recompresses_and_keeps_profile() {
    let rgb = crate::testutil::gradient_rgb_image(2000, 1500, FIXTURE_SEED).into_raw();
    let bytes = build_color_space_pdf(
        ColorSpaceFixture::DirectIcc {
            n: 3,
            profile: None,
        },
        2000,
        1500,
        8,
        rgb,
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "icc-rgb.pdf", &bytes);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(response.output_was_smaller, "ICC RGB raw image must shrink");

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let image = sole_image_stream(&reloaded);
    assert!(
        matches!(image.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"DCTDecode"),
        "image must be re-encoded as JPEG"
    );
    // The ICC profile reference must survive the rewrite.
    let Object::Array(color_space) = image.dict.get(b"ColorSpace").expect("ColorSpace") else {
        panic!(
            "ICC array must be preserved, got {:?}",
            image.dict.get(b"ColorSpace")
        );
    };
    assert!(matches!(&color_space[0], Object::Name(name) if name.as_slice() == b"ICCBased"));
    let Object::Reference(icc_id) = &color_space[1] else {
        panic!("second element must be the profile reference");
    };
    let Object::Stream(icc) = reloaded
        .objects
        .get(icc_id)
        .expect("ICC stream must survive")
    else {
        panic!("profile must stay a stream");
    };
    assert_eq!(icc.dict.get(b"N").ok(), Some(&Object::Integer(3)));

    assert!(
        extracted_text(Path::new(&response.output_path)).contains(FIXTURE_TEXT),
        "text must survive the rewrite"
    );
}

/// Adobe APP14 (transform=0) CMYK polarity pin (PLAN-1.0 §3.2 B1, verified
/// against poppler 26.08 on 2026-09-20). Photoshop stores Adobe-marked CMYK
/// JPEGs inverted (255 − ink); renderers AND the engine's zune-jpeg path
/// both un-invert Adobe-MARKED streams while leaving unmarked ones alone:
/// the plain-storage variant therefore decodes inverted and the
/// Photoshop-inverted variant decodes to the logical colors — and the
/// engine's decode must match poppler's rendering of the same embedded
/// image at every quadrant center.
#[cfg(feature = "cmyk-cms")]
#[test]
fn adobe_app14_cmyk_polarity_matches_poppler() {
    use crate::testutil::{CMYK_APP14_INVERTED, CMYK_APP14_PLAIN, CMYK_APP14_QUADRANTS};

    let dir = tempfile::tempdir().expect("tempdir");
    for (variant, fixture) in [
        ("plain", CMYK_APP14_PLAIN),
        ("inverted", CMYK_APP14_INVERTED),
    ] {
        let Some(image) = super::cmyk::decode_dct_cmyk_stream(fixture, None, None) else {
            panic!("{variant}: fixture must decode as a 4-component CMYK stream");
        };
        let engine = image.to_rgb8();

        // Renderer side: poppler rasterizes the same codestream embedded as
        // DCTDecode/DeviceCMYK (absent pdftoppm degrades to the engine-side
        // polarity assertions only, per the house skip pattern).
        let pdf = build_cmyk_pdf_bytes(fixture.to_vec(), 64, 64);
        let path = write_fixture(dir.path(), &format!("cmyk-app14-{variant}.pdf"), &pdf);
        let prefix = dir.path().join(format!("cmyk-app14-{variant}-render"));
        let rendered = crate::testutil::render_poppler_png(
            &path,
            &prefix,
            &["-r", "96", "-png"],
            &dir.path()
                .join(format!("cmyk-app14-{variant}-render-1.png")),
        )
        .and_then(|png| image::load_from_memory(&png).ok().map(|img| img.to_rgb8()));

        for (label, x, y) in CMYK_APP14_QUADRANTS {
            let pixel = engine.get_pixel(x, y).0;
            let luma = (u16::from(pixel[0]) + u16::from(pixel[1]) + u16::from(pixel[2])) / 3;
            match (variant, label) {
                // Logical TL is white and TR is K-black: the inverted
                // variant must decode to the logical colors, the plain
                // storage (mis-marked Adobe) to their polar opposite.
                // (CMYK inversion is not a luma inversion: mis-marked plain
                // storage turns TL into rich black and TR into composite
                // black — both dark. Only the unambiguous quadrants pin
                // polarity; the engine-vs-poppler equality below carries
                // the full-strength check.)
                ("inverted", "TL") => assert!(luma >= 200, "TL must be white, got {pixel:?}"),
                ("inverted", "TR") => assert!(luma <= 60, "TR must be black, got {pixel:?}"),
                ("plain", "TL") => {
                    assert!(luma <= 60, "plain storage decodes inverted, got {pixel:?}")
                }
                _ => {}
            }
            if let Some(reference) = &rendered {
                let poppler_pixel = reference.get_pixel(x, y).0;
                for channel in 0..3 {
                    let mine = u16::from(pixel[channel]);
                    let theirs = u16::from(poppler_pixel[channel]);
                    assert!(
                        mine.abs_diff(theirs) <= 6,
                        "{variant} {label}: engine ({pixel:?}) must match poppler ({poppler_pixel:?})"
                    );
                }
            }
        }
    }
}

#[cfg(feature = "cmyk-cms")]
#[test]
fn icc_cmyk_raw_image_transcodes_to_rgb() {
    // CMYK plane: 4 channels of gradient, with the RGB reference computed
    // through the same conversion the engine applies. The fixture's 4-byte
    // "profile" fails ICC parsing, so engine and reference both take the
    // calibrated default (or the naive formula without `cmyk-cms`) — the
    // test stays self-consistent in either build. Sized below every preset's
    // edge so the transcode never resizes.
    let (width, height) = (1200u32, 900u32);
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            pixels.extend_from_slice(&[
                (x % 256) as u8,
                (y % 256) as u8,
                ((x + y) % 256) as u8,
                64,
            ]);
        }
    }
    let reference = image::RgbImage::from_raw(
        width,
        height,
        super::cmyk::cmyk_samples_to_rgb(&pixels, Some(&[0x01, 0x02, 0x03, 0x04])),
    )
    .expect("reference plane shape");
    let bytes = build_color_space_pdf(
        ColorSpaceFixture::DirectIcc {
            n: 4,
            profile: None,
        },
        width,
        height,
        8,
        pixels,
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "icc-cmyk.pdf", &bytes);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        no_downscale(cmyk_settings(), 1200),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(response.images_recompressed >= 1, "CMYK ICC must transcode");

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let image = sole_image_stream(&reloaded);
    assert!(
        matches!(image.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"DCTDecode"),
        "CMYK plane must be re-encoded as JPEG, got {:?}",
        image.dict.get(b"Filter")
    );
    // The plane comes back as RGB, so the CMYK profile must NOT ride along —
    // the dict declares the plane-derived device space instead.
    assert!(
        matches!(image.dict.get(b"ColorSpace"), Ok(Object::Name(cs)) if cs.as_slice() == b"DeviceRGB"),
        "output must declare DeviceRGB, got {:?}",
        image.dict.get(b"ColorSpace")
    );

    let decoded = image::load_from_memory(&image.content).expect("output JPEG must decode");
    let psnr =
        luma_psnr_db(&decoded, &DynamicImage::ImageRgb8(reference)).expect("dimensions must match");
    assert!(
        psnr >= CMYK_TRANSCODE_PSNR_FLOOR_DB,
        "CMYK transcode fidelity {psnr:.2} dB fell below the floor"
    );
}

/// PSNR floor for the CMYK → RGB ink-subtraction + JPEG transcode at the
/// maximum preset (measured ≈46 dB on the gradient fixtures; floor pinned
/// with ~5 dB headroom). Only the `cmyk-cms` transcode tests read it.
#[cfg(feature = "cmyk-cms")]
const CMYK_TRANSCODE_PSNR_FLOOR_DB: f64 = 40.0;

#[cfg(feature = "cmyk-cms")]
#[test]
fn device_cmyk_raw_image_transcodes_to_rgb() {
    let (width, height) = (1200u32, 900u32);
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            pixels.extend_from_slice(&[
                ((x * 255 / width) as u8),
                ((y * 255 / height) as u8),
                (((x + y) % 256) as u8),
                ((x / 8) % 256) as u8,
            ]);
        }
    }
    // DeviceCMYK carries no profile: reference through the same
    // profile-less chokepoint the engine uses.
    let reference = image::RgbImage::from_raw(
        width,
        height,
        super::cmyk::cmyk_samples_to_rgb(&pixels, None),
    )
    .expect("reference plane shape");
    let bytes = build_color_space_pdf(
        ColorSpaceFixture::DirectName {
            name: Object::Name(b"DeviceCMYK".to_vec()),
        },
        width,
        height,
        8,
        pixels,
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "device-cmyk.pdf", &bytes);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        no_downscale(cmyk_settings(), 1200),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(
        response.images_recompressed >= 1,
        "DeviceCMYK must transcode"
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let image = sole_image_stream(&reloaded);
    assert!(
        matches!(image.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"DCTDecode"),
        "DeviceCMYK plane must be re-encoded as JPEG"
    );
    assert!(
        matches!(image.dict.get(b"ColorSpace"), Ok(Object::Name(cs)) if cs.as_slice() == b"DeviceRGB"),
        "output must declare DeviceRGB, got {:?}",
        image.dict.get(b"ColorSpace")
    );

    let decoded = image::load_from_memory(&image.content).expect("output JPEG must decode");
    let psnr =
        luma_psnr_db(&decoded, &DynamicImage::ImageRgb8(reference)).expect("dimensions must match");
    assert!(
        psnr >= CMYK_TRANSCODE_PSNR_FLOOR_DB,
        "DeviceCMYK transcode fidelity {psnr:.2} dB fell below the floor"
    );
}

/// A photographic-ish CMYK test plane (0 = no ink): smooth ramps over all
/// four channels — saturated darks included, where the naive formula and a
/// real CMS disagree the most.
#[cfg(feature = "cmyk-cms")]
fn cmyk_fidelity_plane(width: u32, height: u32) -> Vec<u8> {
    let mut plane = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let cyan = (x * 255 / width.max(1)) as u8;
            let magenta = (y * 255 / height.max(1)) as u8;
            let yellow = (cyan / 2).wrapping_add(magenta / 3);
            let key = ((x + y) % 256) as u8;
            plane.extend_from_slice(&[cyan, magenta, yellow, key]);
        }
    }
    plane
}

/// Encode a CMYK plane (0 = no ink) as an Adobe YCCK JPEG — the shape
/// Photoshop writes (APP14 transform 2). The encoder takes inverted
/// samples per the Adobe convention.
#[cfg(feature = "cmyk-cms")]
fn encode_adobe_ycck_jpeg(plane: &[u8], width: u32, height: u32, quality: u8) -> Vec<u8> {
    let inverted: Vec<u8> = plane.iter().map(|byte| 255 - byte).collect();
    let mut output = Vec::new();
    let encoder = jpeg_encoder::Encoder::new(&mut output, quality);
    encoder
        .encode(
            &inverted,
            width as u16,
            height as u16,
            jpeg_encoder::ColorType::CmykAsYcck,
        )
        .expect("encode YCCK JPEG");
    output
}

/// The DCT CMYK path must recover the original CMYK samples (polarity and
/// YCCK inverse) before converting — a mishandled Adobe inversion would
/// tank this far below the floor.
#[cfg(feature = "cmyk-cms")]
#[test]
fn dct_ycck_stream_decodes_with_correct_polarity() {
    let (width, height) = (320u32, 240u32);
    let plane = cmyk_fidelity_plane(width, height);
    let jpeg = encode_adobe_ycck_jpeg(&plane, width, height, 95);

    let decoded = super::cmyk::decode_dct_cmyk_stream(&jpeg, None, None)
        .expect("YCCK JPEG must decode through the raw-plane path");
    assert_eq!(decoded.dimensions(), (width, height));

    let reference = image::RgbImage::from_raw(
        width,
        height,
        super::cmyk::cmyk_samples_to_rgb(&plane, None),
    )
    .expect("reference plane shape");
    let psnr =
        luma_psnr_db(&decoded, &DynamicImage::ImageRgb8(reference)).expect("dimensions must match");
    assert!(
        psnr >= 35.0,
        "YCCK polarity/inverse chain is off: {psnr:.2} dB"
    );
}

/// The 0.7.0 acceptance gate (roadmap P0): after compression with real
/// color management, poppler's rendering of input and output must agree to
/// ≥25 dB PSNR (the 0.6.0 naive baseline measured ≈7.6 dB on the YCCK
/// fixture). Runs both an ICC N=4 raw plane and an Adobe YCCK DCT stream
/// over the embedded CGATS TR 001 profile — the exact transform poppler
/// builds. Best-effort: skipped when `pdftoppm` is not installed.
#[cfg(feature = "cmyk-cms")]
#[test]
fn cmyk_fidelity_matches_poppler_render() {
    const ACCEPTANCE_FLOOR_DB: f64 = 25.0;
    let profile: &[u8] = include_bytes!("../../assets/cgats001-cmyk.icc");

    let (width, height) = (1200u32, 900u32);
    let plane = cmyk_fidelity_plane(width, height);
    let fixtures: [(&str, Vec<u8>); 2] = [
        (
            "icc-raw",
            build_color_space_pdf_ex(
                ColorSpaceFixture::DirectIcc {
                    n: 4,
                    profile: Some(profile.to_vec()),
                },
                width,
                height,
                8,
                plane.clone(),
                false,
            ),
        ),
        (
            "icc-ycck-dct",
            build_color_space_pdf_ex(
                ColorSpaceFixture::DirectIcc {
                    n: 4,
                    profile: Some(profile.to_vec()),
                },
                width,
                height,
                8,
                encode_adobe_ycck_jpeg(&plane, width, height, 95),
                true,
            ),
        ),
    ];

    for (name, bytes) in fixtures {
        let dir = tempfile::tempdir().expect("tempdir");
        let file_name = format!("cmyk-fidelity-{name}.pdf");
        let path = write_fixture(dir.path(), &file_name, &bytes);

        let response = compress_pdf_with_progress(
            path.to_str().unwrap(),
            None,
            cmyk_conservative_settings(),
            noop_cancel_flag(),
            |_| {},
        )
        .expect("compression must succeed");
        assert!(
            response.images_recompressed >= 1,
            "{name}: CMYK must transcode"
        );

        let render = |pdf: &Path, prefix: &str| -> Option<Vec<u8>> {
            crate::testutil::render_poppler_png(
                pdf,
                &dir.path().join(prefix),
                &["-r", "120", "-png"],
                &dir.path().join(format!("{prefix}-1.png")),
            )
        };
        let (Some(before), Some(after)) = (
            render(&path, "before"),
            render(Path::new(&response.output_path), "after"),
        ) else {
            eprintln!("raster check skipped for {name}");
            return;
        };

        let before = image::load_from_memory(&before).expect("raster decodes");
        let after = image::load_from_memory(&after).expect("raster decodes");
        assert_eq!(
            before.dimensions(),
            after.dimensions(),
            "{name}: page geometry"
        );
        let psnr = luma_psnr_db(&before, &after).expect("dimensions match");
        eprintln!("{name}: poppler fidelity {psnr:.2} dB (acceptance ≥{ACCEPTANCE_FLOOR_DB} dB)");
        assert!(
            psnr >= ACCEPTANCE_FLOOR_DB,
            "{name}: CMYK fidelity vs poppler {psnr:.2} dB fell below the \
             {ACCEPTANCE_FLOOR_DB} dB acceptance floor (0.6.0 naive ≈7.6 dB)"
        );
    }
}

/// Conservative preset + CMYK conversion — the acceptance settings. The
/// higher JPEG quality isolates conversion fidelity from re-encode loss.
#[cfg(feature = "cmyk-cms")]
fn cmyk_conservative_settings() -> CompressionSettings {
    CompressionSettings::from_sources(
        None,
        CompressionSettingsOverrides {
            preset: Some("conservative".to_string()),
            cmyk_conversion: Some(true),
            ..Default::default()
        },
    )
}

#[test]
fn cmyk_with_decode_array_stays_untouched() {
    // A /Decode mapping reinterprets samples before rendering; with the
    // conversion opted out, the stream (and its /Decode) must survive
    // untouched in every build.
    let (width, height) = (1600u32, 1200u32);
    let pixels = vec![96u8; (width * height * 4) as usize];
    let bytes = build_color_space_pdf(
        ColorSpaceFixture::DirectName {
            name: Object::Name(b"DeviceCMYK".to_vec()),
        },
        width,
        height,
        8,
        pixels,
    );
    let mut doc = Document::load_mem(&bytes).expect("fixture loads");
    for object in doc.objects.values_mut() {
        if let Object::Stream(stream) = object {
            if matches!(stream.dict.get(b"Subtype"), Ok(Object::Name(name)) if name.as_slice() == b"Image")
            {
                stream.dict.set(
                    "Decode",
                    Object::Array(vec![
                        1.into(),
                        0.into(),
                        1.into(),
                        0.into(),
                        1.into(),
                        0.into(),
                        1.into(),
                        0.into(),
                    ]),
                );
            }
        }
    }
    let mut with_decode = Vec::new();
    doc.save_modern(&mut with_decode)
        .expect("save decode fixture");

    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "cmyk-decode.pdf", &with_decode);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        cmyk_opted_out_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(
        response.images_recompressed, 0,
        "/Decode-carrying CMYK must skip"
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let image = sole_image_stream(&reloaded);
    assert!(
        matches!(image.dict.get(b"ColorSpace"), Ok(Object::Name(cs)) if cs.as_slice() == b"DeviceCMYK"),
        "the CMYK stream must survive untouched"
    );
    assert!(
        image.dict.get(b"Decode").is_ok(),
        "the /Decode array must survive"
    );
}

#[test]
fn cmyk_images_stay_untouched_when_conversion_is_opted_out() {
    // The fidelity gate: opting out of the (default-on) conversion keeps
    // CMYK's original stream; feature-off builds behave the same way for
    // every color request (see converts_cmyk_is_refused_without_cms below).
    let (width, height) = (1200u32, 900u32);
    let pixels = vec![96u8; (width * height * 4) as usize];
    let bytes = build_color_space_pdf(
        ColorSpaceFixture::DirectName {
            name: Object::Name(b"DeviceCMYK".to_vec()),
        },
        width,
        height,
        8,
        pixels,
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "cmyk-opted-out.pdf", &bytes);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        cmyk_opted_out_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(
        response.images_recompressed, 0,
        "opted-out keeps CMYK untouched"
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let image = sole_image_stream(&reloaded);
    assert_eq!(
        image.dict.get(b"BitsPerComponent").ok(),
        Some(&Object::Integer(8))
    );
}

#[test]
fn grayscale_request_implies_cmyk_conversion() {
    // Any color→luma collapse is lossy by intent, so a grayscale request
    // converts CMYK without the explicit opt-in.
    let (width, height) = (1200u32, 900u32);
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    let mut state: u32 = FIXTURE_SEED;
    for _ in 0..width * height * 4 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        pixels.push(((state >> 24) & 0xFF) as u8);
    }
    let bytes = build_color_space_pdf(
        ColorSpaceFixture::DirectName {
            name: Object::Name(b"DeviceCMYK".to_vec()),
        },
        width,
        height,
        8,
        pixels,
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "cmyk-gray.pdf", &bytes);

    let settings = CompressionSettings::from_sources(
        None,
        CompressionSettingsOverrides {
            grayscale: Some(true),
            ..Default::default()
        },
    );
    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        settings,
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(
        response.images_recompressed >= 1,
        "grayscale requests imply the CMYK conversion"
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let image = sole_image_stream(&reloaded);
    assert!(
        matches!(image.dict.get(b"ColorSpace"), Ok(Object::Name(cs)) if cs.as_slice() == b"DeviceGray"),
        "the collapsed plane declares DeviceGray, got {:?}",
        image.dict.get(b"ColorSpace")
    );
}

#[test]
fn cmyk_jpeg_stays_untouched_when_conversion_is_opted_out() {
    // DCT CMYK (silently converted by the JPEG decoder since 0.3) rides the
    // same gate: opted out, the stream is preserved byte-for-byte.
    let (width, height) = (1400u32, 1050u32);
    // Deterministic CMYK JPEG: encode via the RGB path is not possible here,
    // so a gradient DeviceCMYK-flavored JPEG is produced by jpeg-encoding an
    // RGB gradient — the dict declares CMYK, which is what the gate reads.
    let jpeg = encode_jpeg(
        crate::testutil::gradient_rgb_image(width, height, FIXTURE_SEED),
        90,
    );
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let image_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => width as i64,
            "Height" => height as i64,
            "ColorSpace" => "DeviceCMYK",
            "BitsPerComponent" => 8,
            "Filter" => "DCTDecode",
        },
        jpeg.clone(),
    ));
    let resources_id = doc.add_object(dictionary! {
        "XObject" => dictionary! { "Im0" => image_id },
    });
    let content_id = doc.add_object(Stream::new(
        dictionary! {},
        format!("q {width} 0 0 {height} 0 0 cm /Im0 Do Q").into_bytes(),
    ));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => resources_id,
        "MediaBox" => vec![0.into(), 0.into(), width.into(), height.into()],
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    let info_id = doc.add_object(dictionary! {
        "Producer" => Object::string_literal("gate fixture ".repeat(4000)),
    });
    doc.trailer.set("Info", info_id);
    let mut bytes = Vec::new();
    doc.save_modern(&mut bytes).expect("save fixture");

    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "cmyk-dct.pdf", &bytes);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        cmyk_opted_out_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(
        response.images_recompressed, 0,
        "DCT CMYK must stay untouched when opted out"
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let image = sole_image_stream(&reloaded);
    assert_eq!(image.content, jpeg, "payload must be byte-identical");
}

/// Feature-off builds refuse the color conversion even when the setting
/// asks for it: the naive ink-subtraction formula drifts ≈7.6 dB off
/// color-managed renderers, so untouched beats wrong-colored.
#[cfg(not(feature = "cmyk-cms"))]
#[test]
fn converts_cmyk_is_refused_without_cms_support() {
    let (width, height) = (1200u32, 900u32);
    let pixels = vec![96u8; (width * height * 4) as usize];
    let bytes = build_color_space_pdf(
        ColorSpaceFixture::DirectName {
            name: Object::Name(b"DeviceCMYK".to_vec()),
        },
        width,
        height,
        8,
        pixels,
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "cmyk-no-cms.pdf", &bytes);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        cmyk_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(
        response.images_recompressed, 0,
        "explicit opt-in must still be refused without cmyk-cms"
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let image = sole_image_stream(&reloaded);
    assert!(
        matches!(image.dict.get(b"ColorSpace"), Ok(Object::Name(cs)) if cs.as_slice() == b"DeviceCMYK"),
        "the CMYK stream must survive untouched"
    );
}

/// A partial-range `/Decode` cannot be normalized into the rebuilt stream,
/// so the image stays untouched even with the conversion on.
#[cfg(feature = "cmyk-cms")]
#[test]
fn cmyk_with_partial_range_decode_stays_untouched() {
    let (width, height) = (1600u32, 1200u32);
    let pixels = vec![96u8; (width * height * 4) as usize];
    let bytes = build_color_space_pdf(
        ColorSpaceFixture::DirectName {
            name: Object::Name(b"DeviceCMYK".to_vec()),
        },
        width,
        height,
        8,
        pixels,
    );
    let mut doc = Document::load_mem(&bytes).expect("fixture loads");
    for object in doc.objects.values_mut() {
        if let Object::Stream(stream) = object {
            if matches!(stream.dict.get(b"Subtype"), Ok(Object::Name(name)) if name.as_slice() == b"Image")
            {
                stream.dict.set(
                    "Decode",
                    Object::Array(vec![
                        0.2.into(),
                        0.8.into(),
                        0.2.into(),
                        0.8.into(),
                        0.2.into(),
                        0.8.into(),
                        0.2.into(),
                        0.8.into(),
                    ]),
                );
            }
        }
    }
    let mut with_decode = Vec::new();
    doc.save_modern(&mut with_decode)
        .expect("save decode fixture");

    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "cmyk-decode-partial.pdf", &with_decode);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        cmyk_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(
        response.images_recompressed, 0,
        "partial-range /Decode CMYK must skip even with conversion on"
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let image = sole_image_stream(&reloaded);
    assert!(
        matches!(image.dict.get(b"ColorSpace"), Ok(Object::Name(cs)) if cs.as_slice() == b"DeviceCMYK"),
        "the CMYK stream must survive untouched"
    );
    assert!(
        image.dict.get(b"Decode").is_ok(),
        "the /Decode array must survive"
    );
}

#[test]
fn indexed_8bit_image_expands_palette() {
    // 8-bit palette indices from a luma ramp.
    let mut indices = Vec::with_capacity(2000 * 1500);
    for y in 0..1500u32 {
        for x in 0..2000u32 {
            indices.push(((x * 255 / 1999) ^ (y * 255 / 1499)) as u8);
        }
    }
    let bytes = build_color_space_pdf(
        ColorSpaceFixture::DirectIndexed {
            base: Object::Name(b"DeviceRGB".to_vec()),
            hival: 255,
        },
        2000,
        1500,
        8,
        indices,
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "indexed-8.pdf", &bytes);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(response.output_was_smaller, "indexed image must shrink");

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let image = sole_image_stream(&reloaded);
    assert!(
        matches!(image.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"DCTDecode"),
        "palette image must be re-encoded as flat JPEG"
    );
    assert!(
        matches!(image.dict.get(b"ColorSpace"), Ok(Object::Name(cs)) if cs.as_slice() == b"DeviceRGB"),
        "output must declare the base space, got {:?}",
        image.dict.get(b"ColorSpace")
    );
    assert_eq!(
        image.dict.get(b"BitsPerComponent").ok(),
        Some(&Object::Integer(8))
    );
}

#[test]
fn indexed_4bit_image_expands_palette() {
    // 4-bit nibble indices from deterministic noise — a poorly compressible
    // source so the JPEG rewrite actually has room to win.
    let mut state: u32 = FIXTURE_SEED;
    let mut indices = Vec::with_capacity(2000 * 1500);
    for _ in 0..2000 * 1500 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        indices.push(((state >> 24) & 0x0F) as u8);
    }
    let bytes = build_color_space_pdf(
        ColorSpaceFixture::DirectIndexed {
            base: Object::Name(b"DeviceGray".to_vec()),
            hival: 15,
        },
        2000,
        1500,
        4,
        indices,
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "indexed-4.pdf", &bytes);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(
        response.output_was_smaller,
        "4-bit indexed image must shrink"
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let image = sole_image_stream(&reloaded);
    assert!(
        matches!(image.dict.get(b"ColorSpace"), Ok(Object::Name(cs)) if cs.as_slice() == b"DeviceGray"),
        "gray base space must be declared"
    );
}

#[cfg(feature = "cmyk-cms")]
#[test]
fn indexed_cmyk_image_expands_palette_and_converts() {
    // 8-bit noise indices into a 256-entry CMYK palette; the expansion must
    // go through the ink-subtraction conversion, like every other CMYK path.
    // (Noise keeps the flate-compressed stream above the small-stream skip.)
    let (width, height) = (1200u32, 900u32);
    let mut state: u32 = FIXTURE_SEED;
    let mut indices = Vec::with_capacity((width * height) as usize);
    for _ in 0..width * height {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        indices.push(((state >> 24) & 0xFF) as u8);
    }
    let bytes = build_color_space_pdf(
        ColorSpaceFixture::DirectIndexed {
            base: Object::Name(b"DeviceCMYK".to_vec()),
            hival: 255,
        },
        width,
        height,
        8,
        indices.clone(),
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "indexed-cmyk.pdf", &bytes);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        no_downscale(cmyk_settings(), 1200),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(
        response.images_recompressed >= 1,
        "CMYK-indexed image must transcode"
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let image = sole_image_stream(&reloaded);
    assert!(
        matches!(image.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"DCTDecode"),
        "palette image must be re-encoded as flat JPEG"
    );
    assert!(
        matches!(image.dict.get(b"ColorSpace"), Ok(Object::Name(cs)) if cs.as_slice() == b"DeviceRGB"),
        "the converted plane declares the base-free RGB space, got {:?}",
        image.dict.get(b"ColorSpace")
    );

    // Pixel fidelity: decode the output and compare against the palette
    // expansion + conversion computed here (DeviceCMYK base → the
    // profile-less chokepoint, same as the engine).
    let palette_cmyk: Vec<u8> = (0..=255u8)
        .flat_map(|index| [index, 255 - index, (index / 2) + 64, (255 - index) / 2])
        .collect();
    let palette_rgb = super::cmyk::cmyk_samples_to_rgb(&palette_cmyk, None);
    let mut reference = image::RgbImage::new(width, height);
    for (index, pixel) in indices.into_iter().zip(reference.pixels_mut()) {
        let offset = index as usize * 3;
        *pixel = image::Rgb([
            palette_rgb[offset],
            palette_rgb[offset + 1],
            palette_rgb[offset + 2],
        ]);
    }
    let decoded = image::load_from_memory(&image.content).expect("output JPEG must decode");
    let psnr =
        luma_psnr_db(&decoded, &DynamicImage::ImageRgb8(reference)).expect("dimensions must match");
    // Random palette indices decode to per-pixel color noise — the JPEG
    // worst case — so this conversion-correctness test carries its own
    // (measured 21.2 dB, ~1 dB headroom) floor instead of the shared one.
    assert!(
        psnr >= 20.0,
        "indexed CMYK transcode fidelity {psnr:.2} dB fell below the floor"
    );
}

#[test]
fn color_space_alias_resolves_through_resources() {
    let rgb = crate::testutil::gradient_rgb_image(2000, 1500, FIXTURE_SEED).into_raw();
    let bytes = build_color_space_pdf(ColorSpaceFixture::AliasIcc { n: 3 }, 2000, 1500, 8, rgb);
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "alias-icc.pdf", &bytes);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(
        response.output_was_smaller,
        "the aliased ICC image must become compressible"
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let image = sole_image_stream(&reloaded);
    // The rebuilt stream re-declares the ICC array inline (the alias name is
    // meaningless outside the original resource context).
    let Object::Array(color_space) = image.dict.get(b"ColorSpace").expect("ColorSpace") else {
        panic!("rebuilt image must carry the resolved ICC array");
    };
    assert!(matches!(&color_space[0], Object::Name(name) if name.as_slice() == b"ICCBased"));
}

// ---------------------------------------------------------------------------
// JPEG encoder evaluation (image crate vs jpeg-encoder SIMD)
// ---------------------------------------------------------------------------

#[test]
fn jpeg_encoder_candidate_produces_valid_comparable_output() {
    let (width, height) = (1600u32, 1200u32);
    let rgb = fixture_rgb_image(width, height);
    let dynamic = DynamicImage::ImageRgb8(rgb.clone());

    for quality in [58u8, 72, 82] {
        let mut current_cursor = Cursor::new(Vec::new());
        let mut current_encoder = JpegEncoder::new_with_quality(&mut current_cursor, quality);
        current_encoder
            .encode_image(&dynamic)
            .expect("image-crate encode");
        let current_bytes = current_cursor.into_inner();

        let mut candidate_bytes = Vec::new();
        let candidate_encoder = jpeg_encoder::Encoder::new(&mut candidate_bytes, quality);
        candidate_encoder
            .encode(
                rgb.as_raw(),
                width as u16,
                height as u16,
                jpeg_encoder::ColorType::Rgb,
            )
            .expect("jpeg-encoder encode");

        // The candidate's output must decode back through the image crate
        // (the pipeline's decoder) to identical dimensions.
        let decoded = image::load_from_memory(&candidate_bytes)
            .expect("candidate JPEG must be decodable by the image crate");
        assert_eq!(decoded.dimensions(), (width, height));

        // Sizes are recorded with --nocapture; require the candidate to stay
        // within 30% of the current encoder at the same quality number.
        println!(
            "q{quality}: image-crate {} bytes, jpeg-encoder {} bytes ({:+.1}%)",
            current_bytes.len(),
            candidate_bytes.len(),
            (candidate_bytes.len() as f64 / current_bytes.len() as f64 - 1.0) * 100.0
        );
        assert!(
            candidate_bytes.len() <= current_bytes.len() + current_bytes.len() / 3,
            "candidate output at q{quality} is disproportionately larger"
        );
    }
}

// ---------------------------------------------------------------------------
// Soft-mask (transparency) recompression
// ---------------------------------------------------------------------------

#[test]
fn compress_rewrites_smask_alpha() {
    let (width, height) = (1600u32, 1200u32);
    let jpeg = encode_jpeg(fixture_rgb_image(width, height), 95);

    // Deterministic noisy alpha plane.
    let mut state: u32 = 0x0BAD_F00D;
    let smask_gray: Vec<u8> = (0..(width as usize * height as usize))
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        })
        .collect();

    let bytes = build_pdf_bytes_ext(jpeg, width, height, Some(smask_gray), 0);
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "smask.pdf", &bytes);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");

    assert!(
        response.images_recompressed >= 1,
        "the transparent image must be rewritten, not skipped"
    );

    // The output must still carry an SMask on a DCTDecode image stream.
    let output = PathBuf::from(&response.output_path);
    let reloaded = Document::load(&output).expect("output must be a valid PDF");
    let has_transparent_jpeg = reloaded.objects.values().any(|object| {
        let Object::Stream(stream) = object else {
            return false;
        };
        stream.dict.get(b"SMask").is_ok()
            && matches!(stream.dict.get(b"Filter"), Ok(Object::Name(f)) if f.as_slice() == b"DCTDecode")
    });
    assert!(
        has_transparent_jpeg,
        "the rewritten image must keep its soft mask"
    );
}

// ---------------------------------------------------------------------------
// Grayscale re-encoding
// ---------------------------------------------------------------------------

#[test]
fn grayscale_mode_rewrites_color_images_as_device_gray() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());

    let settings = CompressionSettings::from_sources(
        None,
        CompressionSettingsOverrides {
            preset: Some("maximum".to_string()),
            grayscale: Some(true),
            ..Default::default()
        },
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        settings,
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(
        response.images_recompressed >= 1,
        "fixture image must be rewritten"
    );

    let output = PathBuf::from(&response.output_path);
    let reloaded = Document::load(&output).expect("output must be a valid PDF");

    // Every rewritten image must declare DeviceGray and its progressive JPEG
    // payload must decode back through the pipeline's decoder as luma.
    let mut checked = 0;
    for object in reloaded.objects.values() {
        let Object::Stream(stream) = object else {
            continue;
        };
        if !matches!(stream.dict.get(b"Subtype"), Ok(Object::Name(name)) if name.as_slice() == b"Image")
        {
            continue;
        }
        assert!(
            matches!(stream.dict.get(b"ColorSpace"), Ok(Object::Name(cs)) if cs.as_slice() == b"DeviceGray"),
            "rewritten images must be grayscale, got {:?}",
            stream.dict.get(b"ColorSpace")
        );
        // DCTDecode content is the raw JPEG payload — no PDF-side decompression.
        let decoded = image::load_from_memory(&stream.content).expect("JPEG payload must decode");
        assert!(
            !decoded.color().has_color(),
            "decoded image must be single-channel"
        );
        checked += 1;
    }
    assert!(checked >= 1, "at least one image must have been rewritten");
}

// ---------------------------------------------------------------------------
// CCITT Group 4 (bi-level) re-encoding
// ---------------------------------------------------------------------------

fn g4_settings() -> CompressionSettings {
    CompressionSettings::from_sources(
        None,
        CompressionSettingsOverrides {
            preset: Some("maximum".to_string()),
            bilevel_codec: Some(BilevelCodec::CcittG4),
            ..Default::default()
        },
    )
}

/// All image XObject streams of a loaded document.
fn image_streams(document: &Document) -> Vec<&Stream> {
    document
        .objects
        .values()
        .filter_map(|object| match object {
            Object::Stream(stream)
                if matches!(stream.dict.get(b"Subtype"), Ok(Object::Name(name)) if name.as_slice() == b"Image") =>
            {
                Some(stream)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn bilevel_mode_rewrites_near_bilevel_jpegs_as_ccitt_g4() {
    let dir = tempfile::tempdir().expect("tempdir");
    // A grayscale near-bilevel scan under the DEFAULT settings — since the
    // 0.10.0 flip the default codec is G4 and the colorless plane routes to
    // CCITT without any explicit request.
    let jpeg = crate::testutil::encode_gray_jpeg(
        crate::testutil::bilevel_scan_image(2000, 1500, FIXTURE_SEED),
        88,
    );
    let path = write_fixture(
        dir.path(),
        "bilevel-jpeg.pdf",
        &build_gray_pdf_bytes(jpeg, 2000, 1500),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(response.output_was_smaller, "G4 output must beat the JPEG");

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let streams = image_streams(&reloaded);
    assert_eq!(streams.len(), 1, "fixture has exactly one image");
    let stream = streams[0];
    assert!(
        matches!(stream.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"CCITTFaxDecode"),
        "near-bilevel image must be re-encoded as CCITT G4, got {:?} (notices: {:?})",
        stream.dict.get(b"Filter"),
        response.notices
    );
    let parms = match stream.dict.get(b"DecodeParms") {
        Ok(Object::Dictionary(parms)) => parms,
        other => panic!("G4 stream must carry DecodeParms, got {other:?}"),
    };
    assert_eq!(parms.get(b"K").ok(), Some(&Object::Integer(-1)));
    assert_eq!(parms.get(b"BlackIs1").ok(), Some(&Object::Boolean(true)));
    assert_eq!(
        stream.dict.get(b"BitsPerComponent").ok(),
        Some(&Object::Integer(1))
    );
    assert!(
        matches!(stream.dict.get(b"ColorSpace"), Ok(Object::Name(cs)) if cs.as_slice() == b"DeviceGray")
    );
    // The maximum preset caps at 52% of the document's largest image edge
    // (0.9.0 unified table): 52% × 2000 = 1040 → rounded to hundreds = 1000.
    assert_eq!(stream.dict.get(b"Width").ok(), Some(&Object::Integer(1000)));
    assert_eq!(stream.dict.get(b"Height").ok(), Some(&Object::Integer(750)));

    assert!(
        extracted_text(Path::new(&response.output_path)).contains(FIXTURE_TEXT),
        "text must survive the rewrite"
    );
}

#[test]
fn bilevel_mode_keeps_continuous_tone_images_on_jpeg() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        g4_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    for stream in image_streams(&reloaded) {
        assert!(
            matches!(stream.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"DCTDecode"),
            "photographic content must stay on JPEG, got {:?}",
            stream.dict.get(b"Filter")
        );
    }
}

#[test]
fn ccitt_g4_input_transcodes_when_resize_needed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let image = bilevel_scan_image(2400, 1800, FIXTURE_SEED);
    let g4 = encode_ccitt_g4(&image);
    let path = write_fixture(
        dir.path(),
        "ccitt-in.pdf",
        &build_ccitt_pdf_bytes(g4, 2400, 1800, -1),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        g4_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(response.output_was_smaller, "resampled G4 must be smaller");

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let streams = image_streams(&reloaded);
    assert_eq!(streams.len(), 1);
    let stream = streams[0];
    assert!(
        matches!(stream.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"CCITTFaxDecode")
    );
    // 52% of the 2400 px input edge (0.9.0 unified preset table), rounded
    // to hundreds.
    assert_eq!(stream.dict.get(b"Width").ok(), Some(&Object::Integer(1200)));
    assert_eq!(stream.dict.get(b"Height").ok(), Some(&Object::Integer(900)));

    // The rewritten payload must still be a decodable G4 stream with the
    // declared dimensions.
    let mut rows = 0u32;
    let decoded = fax::decoder::decode_g4(stream.content.iter().copied(), 1200, Some(900), |_| {
        rows += 1
    });
    assert!(decoded.is_some(), "output G4 payload must decode");
    assert_eq!(rows, 900);

    assert!(
        extracted_text(Path::new(&response.output_path)).contains(FIXTURE_TEXT),
        "text must survive the rewrite"
    );
}

#[test]
fn ccitt_stream_with_negative_dimensions_is_skipped() {
    let dir = tempfile::tempdir().expect("tempdir");
    let image = bilevel_scan_image(1600, 1200, FIXTURE_SEED);
    let g4_bytes = encode_ccitt_g4(&image);
    let bytes = build_ccitt_pdf_bytes(g4_bytes.clone(), 1600, 1200, -1);

    // Corrupt the stream dimensions: a negative value must never reach the
    // decoded-plane allocation (`as u32` would wrap it into a huge size).
    let mut doc = Document::load_mem(&bytes).expect("fixture loads");
    for object in doc.objects.values_mut() {
        if let Object::Stream(stream) = object {
            if matches!(stream.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"CCITTFaxDecode")
            {
                stream.dict.set("Width", Object::Integer(-1));
                stream.dict.set("Height", Object::Integer(-1));
            }
        }
    }
    let mut corrupted = Vec::new();
    doc.save_modern(&mut corrupted)
        .expect("save corrupted fixture");
    let path = write_fixture(dir.path(), "ccitt-negative.pdf", &corrupted);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        g4_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed, not abort on allocation");
    assert_eq!(
        response.images_recompressed, 0,
        "hostile dimensions must skip"
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let streams = image_streams(&reloaded);
    assert_eq!(streams.len(), 1);
    assert_eq!(
        streams[0].content, g4_bytes,
        "payload must be byte-identical"
    );
}

#[test]
fn ccitt_g3_input_with_undecodable_payload_stays_skipped() {
    let dir = tempfile::tempdir().expect("tempdir");
    let image = bilevel_scan_image(1600, 1200, FIXTURE_SEED);
    // K = 0 declares one-dimensional coding but the payload is G4-coded —
    // the plain reader fails mid-stream and the image must stay untouched
    // (decode failures are skips, never fatal).
    let g4_bytes = encode_ccitt_g4(&image);
    let path = write_fixture(
        dir.path(),
        "ccitt-g3.pdf",
        &build_ccitt_pdf_bytes(g4_bytes.clone(), 1600, 1200, 0),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        g4_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(
        response.images_recompressed, 0,
        "an undecodable G3 payload must stay untouched"
    );
    assert!(response.images_skipped >= 1);

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let streams = image_streams(&reloaded);
    assert_eq!(streams.len(), 1);
    let stream = streams[0];
    let Object::Dictionary(parms) = stream.dict.get(b"DecodeParms").unwrap() else {
        panic!("DecodeParms must survive");
    };
    assert_eq!(parms.get(b"K").ok(), Some(&Object::Integer(0)));
    assert_eq!(stream.content, g4_bytes, "payload must be byte-identical");
}

#[test]
fn target_size_mode_with_bilevel_g4() {
    let dir = tempfile::tempdir().expect("tempdir");
    let jpeg = crate::testutil::encode_gray_jpeg(
        crate::testutil::bilevel_scan_image(2000, 1500, FIXTURE_SEED),
        88,
    );
    let path = write_fixture(
        dir.path(),
        "bilevel-target.pdf",
        &build_gray_pdf_bytes(jpeg, 2000, 1500),
    );
    let original = fs::metadata(&path).expect("fixture metadata").len();
    let target = original * 40 / 100;

    let response = compress_pdf_to_target_size(
        path.to_str().unwrap(),
        None,
        target,
        g4_settings(),
        noop_cancel_flag(),
        &mut |_| {},
    )
    .expect("target-size compression must succeed");
    assert!(
        (response.compressed_size_bytes as u64) <= target,
        "G4 output must fit the budget ({} > {})",
        response.compressed_size_bytes,
        target
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    assert!(
        image_streams(&reloaded).iter().any(|stream| matches!(
            stream.dict.get(b"Filter"),
            Ok(Object::Name(name)) if name.as_slice() == b"CCITTFaxDecode"
        )),
        "the winning round must have materialized a G4 stream"
    );
}

/// Color planes never collapse to bilevel through the codec default: the
/// 0.10.0 decoupling made `bilevel_codec` route colorless planes only, so an
/// RGB near-bilevel image (colored stamps on a document scan) keeps JPEG
/// output and its color under the default settings.
#[test]
fn color_planes_stay_jpeg_under_the_g4_default() {
    let dir = tempfile::tempdir().expect("tempdir");
    let jpeg = encode_jpeg(bilevel_scan_rgb_image(2000, 1500, FIXTURE_SEED), 88);
    let path = write_fixture(
        dir.path(),
        "bilevel-color.pdf",
        &build_pdf_bytes(jpeg, 2000, 1500),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let stream = sole_image_stream(&reloaded);
    assert!(
        matches!(stream.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"DCTDecode"),
        "color planes must stay on JPEG regardless of the bilevel codec, got {:?}",
        stream.dict.get(b"Filter")
    );
    assert!(
        matches!(stream.dict.get(b"ColorSpace"), Ok(Object::Name(cs)) if cs.as_slice() == b"DeviceRGB"),
        "the color must survive the re-encode, got {:?}",
        stream.dict.get(b"ColorSpace")
    );
}

/// `--bilevel jpeg` remains a genuine opt-out of the G4 default.
#[test]
fn explicit_jpeg_bilevel_codec_opts_out_of_g4() {
    let dir = tempfile::tempdir().expect("tempdir");
    let jpeg = crate::testutil::encode_gray_jpeg(
        crate::testutil::bilevel_scan_image(2000, 1500, FIXTURE_SEED),
        88,
    );
    let path = write_fixture(
        dir.path(),
        "bilevel-optout.pdf",
        &build_gray_pdf_bytes(jpeg, 2000, 1500),
    );
    let settings = CompressionSettings::from_sources(
        None,
        CompressionSettingsOverrides {
            preset: Some("maximum".to_string()),
            bilevel_codec: Some(BilevelCodec::Jpeg),
            ..Default::default()
        },
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        settings,
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    assert!(
        matches!(sole_image_stream(&reloaded).dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"DCTDecode"),
        "the explicit jpeg codec must override the G4 default, got {:?}",
        sole_image_stream(&reloaded).dict.get(b"Filter")
    );
}

// ---------------------------------------------------------------------------
// Target-size mode
// ---------------------------------------------------------------------------

#[test]
fn target_size_report_reflects_the_winning_round_params() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());
    let original = fs::metadata(&path).expect("fixture metadata").len();

    // A tight budget under a high-quality, no-resize request: the search
    // must end on lower quality and a smaller edge, and the applied-profile
    // notice must report the winning round's params — not the request's.
    let target = original / 4;
    let settings = CompressionSettings::from_sources(
        None,
        CompressionSettingsOverrides {
            image_quality: Some(95),
            max_image_size_px: Some(4000),
            ..Default::default()
        },
    );
    let mut progress = |_| {};
    let response = compress_pdf_to_target_size(
        path.to_str().unwrap(),
        None,
        target,
        settings,
        noop_cancel_flag(),
        &mut progress,
    )
    .expect("target-size compression must succeed");

    assert!(response.output_was_smaller);
    let notice = response
        .notices
        .iter()
        .find(|n| n.code == "compress.note.appliedProfile")
        .expect("applied profile notice");
    let reported_quality: u8 = notice
        .values
        .get("quality")
        .and_then(|value| value.parse().ok())
        .expect("quality value");
    let reported_edge: u16 = notice
        .values
        .get("maxImageSizePx")
        .and_then(|value| value.parse().ok())
        .expect("edge value");
    assert!(
        reported_quality < 95,
        "the winning round's quality ({reported_quality}) must drop below the request"
    );
    assert!(
        reported_edge < 4000,
        "the winning round's edge ({reported_edge}) must drop below the request"
    );
}

#[test]
fn target_size_mode_meets_budget() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());
    let original = fs::metadata(&path).expect("fixture metadata").len();
    let target = original * 60 / 100;

    let mut progress = |_| {};
    let response = compress_pdf_to_target_size(
        path.to_str().unwrap(),
        None,
        target,
        maximum_settings(),
        noop_cancel_flag(),
        &mut progress,
    )
    .expect("target-size compression must succeed");

    let output = PathBuf::from(&response.output_path);
    let output_len = fs::metadata(&output).expect("output metadata").len();
    assert!(
        output_len <= target,
        "output {output_len} must fit {target}"
    );
    assert!(response
        .notices
        .iter()
        .any(|n| n.code == "compress.note.targetSizeMet"));
    assert_eq!(extracted_text(&path).trim(), extracted_text(&output).trim());
}

#[test]
fn target_size_mode_spends_a_generous_budget_on_quality() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());
    let original = fs::metadata(&path).expect("fixture metadata").len();
    // A generous budget with an aggressive preset: the preset's quality is a
    // starting hint, not a ceiling — leftover budget must buy quality back
    // instead of finishing far under the target.
    let target = original * 90 / 100;

    let mut progress = |_| {};
    let response = compress_pdf_to_target_size(
        path.to_str().unwrap(),
        None,
        target,
        maximum_settings(),
        noop_cancel_flag(),
        &mut progress,
    )
    .expect("target-size compression must succeed");

    assert!(
        (response.compressed_size_bytes as u64) <= target,
        "output must fit the budget"
    );
    let met = response
        .notices
        .iter()
        .find(|notice| notice.code == "compress.note.targetSizeMet")
        .expect("target must be met under a generous budget");
    let winning_quality: i32 = met
        .values
        .get("quality")
        .and_then(|value| value.parse().ok())
        .expect("target-met notice carries the winning quality");
    let preset_quality = i32::from(maximum_settings().image_quality);
    assert!(
        winning_quality > preset_quality,
        "a generous budget must buy quality above the preset's {preset_quality}, got {winning_quality}"
    );
}

#[test]
fn target_size_tight_budget_does_not_strand_at_the_quality_floor() {
    // Regression pin (0.11.0): the quality range used to start at u8::MAX,
    // which both reported a bogus "quality 255" and burned the first two
    // probes on an identical effective-100 encode; the wasted attempts then
    // forced an early edge shrink whose tight range restart pinned the rest
    // of the search at the floor — a 200 KB budget came back ~40% spent at
    // quality 15. The honest range top must instead spend a tight budget on
    // quality: met, in-domain, off the floor, and near the budget.
    let dir = tempfile::tempdir().expect("tempdir");
    let jpeg = encode_jpeg(fixture_rgb_image(1600, 1200), 95);
    let path = write_fixture(
        dir.path(),
        "tight-budget.pdf",
        &build_pdf_bytes(jpeg, 1600, 1200),
    );
    let original = fs::metadata(&path).expect("fixture metadata").len();
    let target = original / 3;

    let response = compress_pdf_to_target_size(
        path.to_str().unwrap(),
        None,
        target,
        maximum_settings(),
        noop_cancel_flag(),
        &mut |_| {},
    )
    .expect("target-size search must succeed");

    assert!(
        (response.compressed_size_bytes as u64) <= target,
        "output must fit the budget"
    );
    let met = response
        .notices
        .iter()
        .find(|notice| notice.code == "compress.note.targetSizeMet")
        .expect("the tight budget must be met");
    let winning_quality: i32 = met
        .values
        .get("quality")
        .and_then(|value| value.parse().ok())
        .expect("target-met notice carries the winning quality");
    assert!(
        winning_quality <= 100,
        "the reported quality must stay in the encoder domain, got {winning_quality}"
    );
    assert!(
        winning_quality > 15,
        "a budget with headroom must not strand the search at the floor quality, got {winning_quality}"
    );
    assert!(
        response.compressed_size_bytes as f64 >= target as f64 * 0.5,
        "a met budget must be substantially spent, got {} of {target} bytes",
        response.compressed_size_bytes
    );
}

#[test]
fn target_size_pipe_accounting_describes_the_emitted_bytes() {
    // Regression pin (0.11.0): the bytes pipeline used to leave the
    // accounting fields at their init values (outputWasSmaller: false,
    // savedBytes: 0) even when the target-size search shrank the output to a
    // fraction of the input — the same JSON reported a success notice.
    use super::target_size::compress_pdf_bytes_to_target_size;

    let jpeg = encode_jpeg(fixture_rgb_image(1600, 1200), 95);
    let input = build_pdf_bytes(jpeg, 1600, 1200);
    let target = input.len() as u64 / 3;

    let outcome = compress_pdf_bytes_to_target_size(
        input.clone(),
        None,
        target,
        maximum_settings(),
        noop_cancel_flag(),
        &mut |_| {},
    )
    .expect("bytes target-size search must succeed");

    assert_eq!(
        outcome.response.compressed_size_bytes as usize,
        outcome.bytes.len(),
        "the reported size must be the emitted bytes"
    );
    assert!(
        outcome.response.output_was_smaller,
        "a shrunken pipe output must be reported as smaller"
    );
    let expected_saved = input.len() - outcome.bytes.len();
    assert_eq!(
        outcome.response.saved_bytes as usize, expected_saved,
        "saved bytes must be original minus emitted"
    );
    let expected_percent = (expected_saved as f32 / input.len() as f32) * 100.0;
    assert!(
        (outcome.response.savings_percent - expected_percent).abs() < 0.01,
        "savings percent must match the emitted bytes"
    );
}

#[test]
fn target_size_mode_reports_best_effort() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());

    // An impossible budget (2 KB for a photographic fixture): the engine must
    // still produce a valid best-effort output with a warning.
    let mut progress = |_| {};
    let response = compress_pdf_to_target_size(
        path.to_str().unwrap(),
        None,
        2_000,
        maximum_settings(),
        noop_cancel_flag(),
        &mut progress,
    )
    .expect("best-effort output must still be produced");

    assert!(PathBuf::from(&response.output_path).exists());
    assert!(response
        .notices
        .iter()
        .any(|n| n.code == "compress.warning.targetSizeMissed"));
}

// ---------------------------------------------------------------------------
// Skip-policy adaptive behavior (image-heavy documents, grayscale forcing)
// ---------------------------------------------------------------------------

/// Build a PDF with `count` distinct small gradient JPEG images (one per
/// page), each sized to land between the tiny and small skip thresholds.
fn build_many_small_image_pdf(dir: &Path, count: usize) -> PathBuf {
    use crate::testutil::{encode_jpeg, gradient_rgb_image};

    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let mut kids = Vec::new();

    for index in 0..count {
        let image = gradient_rgb_image(800, 600, 0xA1B2_C3D4u32.wrapping_add(index as u32));
        let jpeg = encode_jpeg(image, 90);
        let image_id = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 800,
                "Height" => 600,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "Filter" => "DCTDecode",
            },
            jpeg,
        ));
        let resources_id = doc.add_object(dictionary! {
            "XObject" => dictionary! { "Im0" => image_id },
        });
        let content_id = doc.add_object(Stream::new(
            dictionary! {},
            b"q 500 0 0 375 48 400 cm /Im0 Do Q\n".to_vec(),
        ));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => resources_id,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        });
        kids.push(Object::Reference(page_id));
    }

    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => count as i64,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);

    let path = dir.join("many-small-images.pdf");
    doc.save(&path).expect("save many-image fixture");
    path
}

fn balanced_settings() -> CompressionSettings {
    CompressionSettings::from_sources(
        None,
        CompressionSettingsOverrides {
            preset: Some("balanced".to_string()),
            ..Default::default()
        },
    )
}

#[test]
fn image_heavy_documents_recompress_small_streams() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = build_many_small_image_pdf(dir.path(), 30);

    // Sanity: every image sits between the tiny floor and the small-stream
    // skip threshold, within the balanced edge — the exact band the lift
    // is designed to unlock.
    let document = Document::load(&path).expect("load fixture");
    let sizes: Vec<usize> = document
        .objects
        .values()
        .filter_map(|object| match object {
            Object::Stream(stream) if stream.dict.get(b"Filter").is_ok() => {
                Some(stream.content.len())
            }
            _ => None,
        })
        .collect();
    assert_eq!(sizes.len(), 30);
    for size in sizes {
        assert!(
            size > super::encode::TINY_JPEG_STREAM_BYTES && size <= 64 * 1024,
            "fixture image of {size} bytes is outside the small-stream band"
        );
    }

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        balanced_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(
        response.images_recompressed, 30,
        "image-heavy documents must re-encode compact small images"
    );
    assert!(response.compressed_size_bytes < response.original_size_bytes);
}

#[test]
fn small_document_keeps_skipping_small_streams() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = build_many_small_image_pdf(dir.path(), 4);

    // Absolute cap at the fixture images' own edge: the percent preset table
    // (0.9.0) would cap 68% of 800 px and turn these into rescale targets —
    // this test pins the image-count skip heuristic, not resampling.
    let settings = no_downscale(balanced_settings(), 800);
    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        settings,
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(
        response.images_recompressed, 0,
        "below the image-count threshold, small within-target images stay skipped"
    );
}

#[test]
fn grayscale_mode_forces_small_image_recompression() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = build_many_small_image_pdf(dir.path(), 4);
    let settings = CompressionSettings::from_sources(
        None,
        CompressionSettingsOverrides {
            preset: Some("balanced".to_string()),
            grayscale: Some(true),
            ..Default::default()
        },
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        settings,
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(
        response.images_recompressed, 4,
        "an explicit grayscale request must override the small-stream skip"
    );

    // The rewritten images must be DeviceGray.
    let output = Document::load(&response.output_path).expect("reload output");
    let gray_images = output
        .objects
        .values()
        .filter_map(|object| match object {
            Object::Stream(stream) => Some(stream),
            _ => None,
        })
        .filter(|stream| {
            stream
                .dict
                .get(b"Subtype")
                .ok()
                .and_then(|value| value.as_name().ok())
                == Some(b"Image".as_slice())
        })
        .filter(|stream| {
            stream
                .dict
                .get(b"ColorSpace")
                .ok()
                .and_then(|value| value.as_name().ok())
                == Some(b"DeviceGray".as_slice())
        })
        .count();
    assert_eq!(gray_images, 4);
}

// ---------------------------------------------------------------------------
// Output-not-smaller guard
// ---------------------------------------------------------------------------

#[test]
fn compress_never_writes_a_larger_output() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());
    let original_bytes = fs::read(&path).expect("read original");

    let mut document = Document::load(&path).expect("load fixture");
    document.prune_objects();
    let mut stats = crate::pdf::compressor::CompressionStats::default();
    let output_path = dir.path().join("would-be-output.pdf");

    // Claim an original far smaller than any serialization can be.
    let response = super::compressor::save_and_build_response(
        &mut document,
        &output_path,
        64,
        Instant::now(),
        &maximum_settings(),
        &mut stats,
        &noop_cancel_flag(),
        "test",
    )
    .expect("response must be built");

    assert!(!response.output_was_smaller);
    assert_eq!(response.output_path, "");
    assert_eq!(response.saved_bytes, 0.0);
    assert_eq!(response.savings_percent, 0.0);
    assert!(
        !output_path.exists(),
        "nothing may be written when it cannot win"
    );
    assert!(response
        .notices
        .iter()
        .any(|notice| notice.code == "compress.warning.outputNotSmaller"));
    assert_eq!(fs::read(&path).expect("re-read original"), original_bytes);
}

#[test]
fn guard_zero_byte_original_still_writes_the_serialization() {
    // Pins the `original_size_bytes > 0` guard on the not-smaller check:
    // "could not beat the original" is only meaningful against a strictly
    // positive original. An empty original is unreachable through the file
    // entry points (loading fails first), so this test pins the direct-call
    // contract: the serialization is written and reported as a win with
    // zero savings.
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());

    let mut document = Document::load(&path).expect("load fixture");
    document.prune_objects();
    let mut stats = crate::pdf::compressor::CompressionStats::default();
    let output_path = dir.path().join("zero-original.pdf");

    let response = super::compressor::save_and_build_response(
        &mut document,
        &output_path,
        0,
        Instant::now(),
        &maximum_settings(),
        &mut stats,
        &noop_cancel_flag(),
        "test",
    )
    .expect("response must be built");

    assert!(response.output_was_smaller);
    assert!(output_path.exists(), "the serialization must be written");
    assert_eq!(response.saved_bytes, 0.0);
    assert_eq!(response.savings_percent, 0.0);
    assert!(!response
        .notices
        .iter()
        .any(|notice| notice.code == "compress.warning.outputNotSmaller"));
}

// ---------------------------------------------------------------------------
// Bytes pipeline (CLI stdin/stdout mode)
// ---------------------------------------------------------------------------

#[test]
fn bytes_pipeline_compresses_and_reports() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());
    let input = fs::read(&path).expect("read fixture bytes");

    let outcome = super::compress_pdf_bytes_with_progress(
        input.clone(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("bytes compression must succeed");

    assert!(
        outcome.response.output_was_smaller,
        "image fixture must shrink"
    );
    assert_eq!(outcome.response.output_path, "<stdout>");
    assert_eq!(
        outcome.response.compressed_size_bytes,
        outcome.bytes.len() as f64,
        "reported size must match the returned bytes"
    );
    assert!(outcome.bytes.len() < input.len());
    assert_eq!(
        outcome.response.saved_bytes,
        (input.len() - outcome.bytes.len()) as f64
    );
    assert_eq!(
        outcome.response.savings_percent,
        ((input.len() - outcome.bytes.len()) as f32 / input.len() as f32) * 100.0
    );

    let reloaded = Document::load_mem(&outcome.bytes).expect("output bytes must be a valid PDF");
    assert_eq!(reloaded.get_pages().len(), 1);
    assert!(
        extracted_text_from_bytes(&outcome.bytes).contains(FIXTURE_TEXT),
        "text must survive the pipeline rewrite"
    );
}

#[test]
fn bytes_pipeline_passes_the_original_through_when_not_smaller() {
    // Deterministic no-win input: the fixture already serialized through
    // lopdf's canonical prune + renumber + save path, compressed with every
    // optimization disabled — the pipeline's own serialization reproduces
    // the same bytes, which cannot beat the original. The pipe contract:
    // hand the original bytes downstream untouched (never run dry), with
    // the standard not-smaller notice prepended.
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());
    let mut canonical = Document::load(&path).expect("load fixture");
    canonical.prune_objects();
    canonical.renumber_objects();
    let mut input = Vec::new();
    canonical
        .save_modern(&mut input)
        .expect("canonical fixture bytes");

    let inert = CompressionSettings::from_sources(
        None,
        CompressionSettingsOverrides {
            optimize_images: Some(false),
            compress_streams: Some(false),
            strip_metadata: Some(false),
            ..Default::default()
        },
    );

    let outcome = super::compress_pdf_bytes_with_progress(
        input.clone(),
        None,
        inert,
        noop_cancel_flag(),
        |_| {},
    )
    .expect("bytes compression must succeed");

    assert!(
        !outcome.response.output_was_smaller,
        "an inert pass over canonical bytes must not claim a win"
    );
    assert_eq!(outcome.bytes, input, "passthrough must be byte-identical");
    assert_eq!(outcome.response.compressed_size_bytes, input.len() as f64);
    assert_eq!(outcome.response.saved_bytes, 0.0);
    assert_eq!(outcome.response.savings_percent, 0.0);
    assert_eq!(
        outcome
            .response
            .notices
            .first()
            .map(|notice| notice.code.as_str()),
        Some("compress.warning.outputNotSmaller")
    );
}

#[test]
fn bytes_pipeline_target_size_searches_in_memory() {
    // 0.9.0: the bytes pipeline gained the target-size search — the same
    // bisection the file path runs, but every probe stays in memory and the
    // pipe semantics (valid PDF out, passthrough when nothing wins) hold.
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());
    let input = fs::read(&path).expect("read fixture");

    let target = 60 * 1024;
    let outcome = super::compress_pdf_bytes_to_target_size(
        input,
        None,
        target as u64,
        balanced_settings(),
        noop_cancel_flag(),
        &mut |_| {},
    )
    .expect("target-size bytes compression must succeed");

    let codes: Vec<&str> = outcome
        .response
        .notices
        .iter()
        .map(|notice| notice.code.as_str())
        .collect();
    let met = codes.contains(&"compress.note.targetSizeMet");
    let missed = codes.contains(&"compress.warning.targetSizeMissed");
    assert!(
        met ^ missed,
        "exactly one of targetSizeMet/targetSizeMissed must appear, got {codes:?}"
    );
    if met {
        assert!(
            outcome.bytes.len() as u64 <= target as u64,
            "a met target must produce at most {} bytes, got {}",
            target,
            outcome.bytes.len()
        );
    }
    assert!(
        lopdf::Document::load_mem(&outcome.bytes).is_ok(),
        "the pipe must always carry a valid PDF"
    );
    assert_eq!(outcome.response.output_path, "<stdout>");
}

#[test]
fn bytes_pipeline_classifies_encrypted_inputs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());
    encrypt_fixture(&path, "owner-secret", "user-secret");
    let input = fs::read(&path).expect("read encrypted fixture");

    let missing = super::compress_pdf_bytes_with_progress(
        input.clone(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect_err("user-password bytes must fail without a password");
    assert!(matches!(missing, AppError::PasswordRequired));

    // An empty password is no password: it must classify as "missing"
    // (PasswordRequired), not as a failed attempt (WrongPassword).
    let blank = super::compress_pdf_bytes_with_progress(
        input.clone(),
        Some(""),
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect_err("an empty password must fail like a missing one");
    assert!(matches!(blank, AppError::PasswordRequired));

    let wrong = super::compress_pdf_bytes_with_progress(
        input,
        Some("not-the-password"),
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect_err("a wrong password must fail");
    assert!(matches!(wrong, AppError::WrongPassword));
}

// ---------------------------------------------------------------------------
// JPX (JPEG 2000) input — the feature-gated C decode path
// ---------------------------------------------------------------------------

/// Build a one-page PDF whose single embedded image is a JPXDecode stream
/// carrying the given codestream bytes. `filter` defaults to the plain
/// `/JPXDecode` name; tests pass an array to exercise mixed chains.
#[cfg(feature = "jpx")]
fn build_jpx_pdf_bytes_ext(codestream: &[u8], width: u32, height: u32, filter: Object) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let info_id = doc.add_object(dictionary! {
        "Producer" => Object::string_literal("pdf-compressor test fixture"),
    });
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });

    let image_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => width as i64,
            "Height" => height as i64,
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8,
            "Filter" => filter,
        },
        codestream.to_vec(),
    ));
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! { "F1" => font_id },
        "XObject" => dictionary! { "Im0" => image_id },
    });
    let content = format!(
        "q 400 0 0 300 72 400 cm /Im0 Do Q\nBT /F1 24 Tf 72 720 Td ({FIXTURE_TEXT}) Tj ET\n"
    );
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => resources_id,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    doc.trailer.set("Info", info_id);

    let mut bytes = Vec::new();
    doc.save_modern(&mut bytes)
        .expect("failed to save JPX fixture PDF");
    bytes
}

#[cfg(feature = "jpx")]
fn build_jpx_pdf_bytes(codestream: &[u8], width: u32, height: u32) -> Vec<u8> {
    build_jpx_pdf_bytes_ext(
        codestream,
        width,
        height,
        Object::Name(b"JPXDecode".to_vec()),
    )
}

/// PSNR floor for the JPX → JPEG transcode at the maximum preset, measured
/// with ~2 dB headroom against the observed value (same pinning discipline
/// as the preset quality gates).
#[cfg(feature = "jpx")]
const JPX_TRANSCODE_PSNR_FLOOR_DB: f64 = 22.0;

#[cfg(feature = "jpx")]
#[test]
fn jpx_rgb_codestream_transcodes_to_jpeg() {
    use crate::testutil::{jpx_rgb_reference, JPX_PLANE_HEIGHT, JPX_PLANE_WIDTH, JPX_RGB_J2K};

    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(
        dir.path(),
        "jpx-rgb.pdf",
        &build_jpx_pdf_bytes(JPX_RGB_J2K, JPX_PLANE_WIDTH, JPX_PLANE_HEIGHT),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        no_downscale(maximum_settings(), JPX_PLANE_WIDTH.max(JPX_PLANE_HEIGHT)),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("JPX compression must succeed");
    assert!(
        response.images_recompressed >= 1,
        "the JPX image must be actionable, notices: {:?}",
        response.notices
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let stream = sole_image_stream(&reloaded);
    assert!(
        matches!(stream.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"DCTDecode"),
        "JPX must transcode to JPEG, got {:?}",
        stream.dict.get(b"Filter")
    );
    assert!(
        matches!(stream.dict.get(b"ColorSpace"), Ok(Object::Name(cs)) if cs.as_slice() == b"DeviceRGB"),
        "the plane-derived space must be declared, got {:?}",
        stream.dict.get(b"ColorSpace")
    );
    assert_eq!(
        stream.dict.get(b"Width").ok(),
        Some(&Object::Integer(i64::from(JPX_PLANE_WIDTH)))
    );
    assert_eq!(
        stream.dict.get(b"Height").ok(),
        Some(&Object::Integer(i64::from(JPX_PLANE_HEIGHT)))
    );

    let decoded = image::load_from_memory(&stream.content).expect("output JPEG must decode");
    let reference = DynamicImage::ImageRgb8(jpx_rgb_reference());
    let psnr = luma_psnr_db(&decoded, &reference).expect("dimensions must match the fixture");
    assert!(
        psnr >= JPX_TRANSCODE_PSNR_FLOOR_DB,
        "JPX transcode fidelity {psnr:.2} dB fell below the floor"
    );

    assert!(
        extracted_text(Path::new(&response.output_path)).contains(FIXTURE_TEXT),
        "text must survive the rewrite"
    );
}

#[cfg(feature = "jpx")]
#[test]
fn jpx_jp2_container_transcodes_identically_to_raw_codestream() {
    use crate::testutil::{JPX_PLANE_HEIGHT, JPX_PLANE_WIDTH, JPX_RGB_J2K, JPX_RGB_JP2};

    let dir = tempfile::tempdir().expect("tempdir");
    let raw_path = write_fixture(
        dir.path(),
        "jpx-raw.pdf",
        &build_jpx_pdf_bytes(JPX_RGB_J2K, JPX_PLANE_WIDTH, JPX_PLANE_HEIGHT),
    );
    let container_path = write_fixture(
        dir.path(),
        "jpx-jp2.pdf",
        &build_jpx_pdf_bytes(JPX_RGB_JP2, JPX_PLANE_WIDTH, JPX_PLANE_HEIGHT),
    );

    let mut outputs = Vec::new();
    for path in [&raw_path, &container_path] {
        let response = compress_pdf_with_progress(
            path.to_str().unwrap(),
            None,
            maximum_settings(),
            noop_cancel_flag(),
            |_| {},
        )
        .expect("compression must succeed");
        assert!(response.images_recompressed >= 1);
        outputs.push(response.output_path);
    }

    // The two committed fixtures are pixel-identical after decode, and the
    // encoder is a pure function of the plane, so the outputs must match
    // byte for byte.
    let raw_doc = Document::load(&outputs[0]).expect("reload raw output");
    let raw_image = sole_image_stream(&raw_doc);
    let container_doc = Document::load(&outputs[1]).expect("reload container output");
    let container_image = sole_image_stream(&container_doc);
    assert!(
        matches!(raw_image.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"DCTDecode"),
        "the raw codestream must have transcoded, got {:?}",
        raw_image.dict.get(b"Filter")
    );
    assert_eq!(
        raw_image.content, container_image.content,
        "JP2 container and raw codestream must produce identical JPEG bytes"
    );
}

/// Subsampled (4:2:0) JPX with an SYCC declaration: the chroma planes are
/// upsampled to the full grid and converted through the BT.601 inverse.
/// The fixture's chroma is neutral, so the expected RGB is exactly the
/// luma plane — a non-self-referential anchor for the whole chain.
#[cfg(feature = "jpx")]
#[test]
fn jpx_subsampled_sycc_transcodes_with_upsampled_chroma() {
    use crate::testutil::{
        jpx_sub420_reference, JPX_SUB420_HEIGHT, JPX_SUB420_JP2, JPX_SUB420_WIDTH,
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(
        dir.path(),
        "jpx-sub420-sycc.pdf",
        &build_jpx_pdf_bytes(JPX_SUB420_JP2, JPX_SUB420_WIDTH, JPX_SUB420_HEIGHT),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        no_downscale(maximum_settings(), JPX_SUB420_WIDTH.max(JPX_SUB420_HEIGHT)),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(
        response.images_recompressed >= 1,
        "the subsampled JPX image must be actionable, notices: {:?}",
        response.notices
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let stream = sole_image_stream(&reloaded);
    assert!(
        matches!(stream.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"DCTDecode"),
        "subsampled JPX must transcode to JPEG, got {:?}",
        stream.dict.get(b"Filter")
    );
    assert_eq!(
        stream.dict.get(b"Width").ok(),
        Some(&Object::Integer(i64::from(JPX_SUB420_WIDTH))),
        "the rebuilt plane is at the full image grid"
    );

    let decoded = image::load_from_memory(&stream.content).expect("output JPEG decodes");
    let psnr = luma_psnr_db(&decoded, &DynamicImage::ImageLuma8(jpx_sub420_reference()))
        .expect("dimensions must match");
    // Neutral chroma makes RGB ≡ luma at the plane level (the identity is
    // pinned exactly by the unit test in jpx.rs); the residual here is the
    // maximum-preset JPEG re-quantizing the sawtooth gradient — the same
    // pattern the shared JPX floor accounts for (measured ≈27.9 dB).
    assert!(
        psnr >= 25.0,
        "SYCC upsampling fidelity {psnr:.2} dB fell below the floor"
    );
}

/// Subsampled JPX without a color-space declaration (raw J2K codestream):
/// upsampling applies, the plane semantics of the non-subsampled path stay
/// (component order → RGB), with no hidden color transform.
#[cfg(feature = "jpx")]
#[test]
fn jpx_subsampled_unspecified_keeps_plane_semantics() {
    use crate::testutil::{
        jpx_sub420_reference, JPX_SUB420_HEIGHT, JPX_SUB420_J2K, JPX_SUB420_WIDTH,
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(
        dir.path(),
        "jpx-sub420-raw.pdf",
        &build_jpx_pdf_bytes(JPX_SUB420_J2K, JPX_SUB420_WIDTH, JPX_SUB420_HEIGHT),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        no_downscale(maximum_settings(), JPX_SUB420_WIDTH.max(JPX_SUB420_HEIGHT)),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(response.images_recompressed >= 1);

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let stream = sole_image_stream(&reloaded);
    assert!(
        matches!(stream.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"DCTDecode"),
        "subsampled J2K must transcode, got {:?}",
        stream.dict.get(b"Filter")
    );

    // Plane semantics: R = upsampled luma gradient, G = B = neutral 128.
    let decoded = image::load_from_memory(&stream.content).expect("output JPEG decodes");
    let luma = jpx_sub420_reference();
    let mut reference = image::RgbImage::new(JPX_SUB420_WIDTH, JPX_SUB420_HEIGHT);
    for (luma_pixel, pixel) in luma.pixels().zip(reference.pixels_mut()) {
        *pixel = image::Rgb([luma_pixel.0[0], 128, 128]);
    }
    let psnr =
        luma_psnr_db(&decoded, &DynamicImage::ImageRgb8(reference)).expect("dimensions must match");
    assert!(
        psnr >= 25.0,
        "plane-semantics fidelity {psnr:.2} dB fell below the floor"
    );
}

/// A DCT-encoded soft mask reuses the main JPEG decoder (P2 of the 0.7.0
/// roadmap): the image rewrites instead of skipping, and the rebuilt mask
/// is the decoded, flate-compressed alpha plane.
#[test]
fn smask_dct_encoded_image_transcodes() {
    let (width, height) = (1300u32, 900u32);
    let jpeg = encode_jpeg(fixture_rgb_image(width, height), 95);

    // Deterministic alpha ramp, encoded as a grayscale JPEG.
    let alpha: image::GrayImage =
        image::ImageBuffer::from_fn(width, height, |x, y| image::Luma([((x + y) % 256) as u8]));
    let mut alpha_jpeg = Vec::new();
    let encoder = jpeg_encoder::Encoder::new(&mut alpha_jpeg, 95);
    encoder
        .encode(
            alpha.as_raw(),
            width as u16,
            height as u16,
            jpeg_encoder::ColorType::Luma,
        )
        .expect("encode alpha JPEG");
    let smask = Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => width as i64,
            "Height" => height as i64,
            "ColorSpace" => "DeviceGray",
            "BitsPerComponent" => 8,
            "Filter" => "DCTDecode",
        },
        alpha_jpeg,
    );

    let bytes = build_pdf_bytes_smask_stream(jpeg, width, height, Some(smask), 0);
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "smask-dct.pdf", &bytes);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        // Absolute cap at the fixture's own edge — the alpha round-trip
        // assertions compare against the unscaled ramp coordinates.
        no_downscale(maximum_settings(), 1300),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(
        response.images_recompressed >= 1,
        "the DCT-masked image must be rewritten, not skipped, notices: {:?}",
        response.notices
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    // Resolve the rebuilt image's /SMask reference and inspect the mask.
    let smask_id = reloaded.objects.values().find_map(|object| {
        let Object::Stream(stream) = object else {
            return None;
        };
        match stream.dict.get(b"SMask") {
            Ok(Object::Reference(id)) => Some(id),
            _ => None,
        }
    });
    let Some(smask_id) = smask_id else {
        panic!("the rebuilt image must keep its soft-mask reference");
    };
    let Object::Stream(smask) = reloaded.objects.get(smask_id).expect("SMask object exists") else {
        panic!("the SMask target must be a stream");
    };
    assert!(
        matches!(smask.dict.get(b"Filter"), Ok(Object::Name(f)) if f.as_slice() == b"FlateDecode"),
        "the rebuilt mask is a flate-compressed gray plane, got {:?}",
        smask.dict.get(b"Filter")
    );
    let decoded = image::GrayImage::from_raw(
        width,
        height,
        smask
            .get_plain_content()
            .expect("rebuilt mask decompresses"),
    )
    .expect("rebuilt mask decodes");
    // The alpha survives the JPEG→plane→flate round-trip at high quality.
    let mut identical = 0;
    for (a, b) in decoded.pixels().zip(alpha.pixels()) {
        if a.0[0].abs_diff(b.0[0]) <= 2 {
            identical += 1;
        }
    }
    assert!(
        identical * 10 >= (width * height) as usize * 9,
        "the rebuilt alpha must track the original within ±2 for ≥90% of samples"
    );
}

/// A JPX-encoded soft mask reuses the JPX decoder (feature build): same
/// rewrite outcome as the DCT variant.
#[cfg(feature = "jpx")]
#[test]
fn smask_jpx_encoded_image_transcodes() {
    use crate::testutil::{JPX_GRAY_J2K, JPX_PLANE_HEIGHT, JPX_PLANE_WIDTH};

    let (width, height) = (1600u32, 1200u32);
    let jpeg = encode_jpeg(fixture_rgb_image(width, height), 95);
    let smask = Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => JPX_PLANE_WIDTH as i64,
            "Height" => JPX_PLANE_HEIGHT as i64,
            "ColorSpace" => "DeviceGray",
            "BitsPerComponent" => 8,
            "Filter" => "JPXDecode",
        },
        JPX_GRAY_J2K.to_vec(),
    );

    let bytes = build_pdf_bytes_smask_stream(jpeg, width, height, Some(smask), 0);
    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "smask-jpx.pdf", &bytes);

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(
        response.images_recompressed >= 1,
        "the JPX-masked image must be rewritten, not skipped, notices: {:?}",
        response.notices
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let has_smask = reloaded.objects.values().any(|object| {
        let Object::Stream(stream) = object else { return false };
        stream.dict.get(b"SMask").is_ok()
            && matches!(stream.dict.get(b"Filter"), Ok(Object::Name(f)) if f.as_slice() == b"DCTDecode")
    });
    assert!(has_smask, "the rewritten image must keep its soft mask");
}

#[cfg(all(feature = "jpx", feature = "ccitt"))]
#[test]
fn jpx_bilevel_scan_transcodes_to_g4() {
    use crate::testutil::{JPX_BILEVEL_HEIGHT, JPX_BILEVEL_J2K, JPX_BILEVEL_WIDTH};

    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(
        dir.path(),
        "jpx-bilevel.pdf",
        &build_jpx_pdf_bytes(JPX_BILEVEL_J2K, JPX_BILEVEL_WIDTH, JPX_BILEVEL_HEIGHT),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        no_downscale(g4_settings(), JPX_BILEVEL_WIDTH.max(JPX_BILEVEL_HEIGHT)),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(
        response.images_recompressed >= 1,
        "bilevel JPX must transcode"
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let stream = sole_image_stream(&reloaded);
    assert!(
        matches!(stream.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"CCITTFaxDecode"),
        "near-bilevel JPX must transcode to G4, got {:?}",
        stream.dict.get(b"Filter")
    );
    // The rewritten payload must still be a decodable G4 stream.
    let mut rows = 0u32;
    let decoded = fax::decoder::decode_g4(
        stream.content.iter().copied(),
        JPX_BILEVEL_WIDTH,
        Some(JPX_BILEVEL_HEIGHT),
        |_| rows += 1,
    );
    assert!(decoded.is_some(), "output G4 payload must decode");
    assert_eq!(rows, JPX_BILEVEL_HEIGHT);
}

#[cfg(feature = "jpx")]
#[test]
fn jpx_stream_with_mismatched_dictionary_stays_untouched() {
    use crate::testutil::{JPX_PLANE_HEIGHT, JPX_PLANE_WIDTH, JPX_RGB_J2K};

    let dir = tempfile::tempdir().expect("tempdir");
    // The dictionary declares dimensions the codestream does not carry: the
    // shape gate passes but decode refuses the mismatch — a skip, never a
    // wrong-size rewrite.
    let path = write_fixture(
        dir.path(),
        "jpx-mismatch.pdf",
        &build_jpx_pdf_bytes(JPX_RGB_J2K, JPX_PLANE_WIDTH + 64, JPX_PLANE_HEIGHT),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(response.images_recompressed, 0, "mismatched dims must skip");
    assert!(response.images_skipped >= 1);

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let stream = sole_image_stream(&reloaded);
    assert!(
        matches!(stream.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"JPXDecode"),
        "the JPX stream must survive untouched"
    );
    assert_eq!(
        stream.content, JPX_RGB_J2K,
        "payload must be byte-identical"
    );
}

#[cfg(feature = "jpx")]
#[test]
fn jpx_flate_mixed_chain_stays_untouched() {
    use crate::testutil::{JPX_PLANE_HEIGHT, JPX_PLANE_WIDTH, JPX_RGB_J2K};

    let dir = tempfile::tempdir().expect("tempdir");
    let filter = Object::Array(vec![
        Object::Name(b"FlateDecode".to_vec()),
        Object::Name(b"JPXDecode".to_vec()),
    ]);
    let path = write_fixture(
        dir.path(),
        "jpx-mixed.pdf",
        &build_jpx_pdf_bytes_ext(
            // Flate-compress the codestream so the chain is honest.
            &flate2_compress(JPX_RGB_J2K),
            JPX_PLANE_WIDTH,
            JPX_PLANE_HEIGHT,
            filter,
        ),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(response.images_recompressed, 0, "mixed chains must skip");

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let stream = sole_image_stream(&reloaded);
    assert!(
        matches!(stream.dict.get(b"Filter"), Ok(Object::Array(_))),
        "the mixed filter chain must survive untouched"
    );
}

#[cfg(feature = "jpx")]
fn flate2_compress(data: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).expect("flate compress");
    encoder.finish().expect("flate finish")
}

#[cfg(feature = "jpx")]
#[test]
fn jpx_target_size_search_covers_the_new_codec() {
    use crate::testutil::{JPX_PLANE_HEIGHT, JPX_PLANE_WIDTH, JPX_RGB_J2K};

    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(
        dir.path(),
        "jpx-target.pdf",
        &build_jpx_pdf_bytes(JPX_RGB_J2K, JPX_PLANE_WIDTH, JPX_PLANE_HEIGHT),
    );

    let response = compress_pdf_to_target_size(
        path.to_str().unwrap(),
        None,
        48 * 1024,
        maximum_settings(),
        noop_cancel_flag(),
        &mut |_| {},
    )
    .expect("target-size search must succeed on JPX input");
    assert!(
        (response.compressed_size_bytes as i64 - 48 * 1024).abs() < 16 * 1024,
        "search must land near the target, got {}",
        response.compressed_size_bytes
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let stream = sole_image_stream(&reloaded);
    assert!(
        matches!(stream.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"DCTDecode"),
        "the search must materialize a JPEG transcode"
    );
}

// ---------------------------------------------------------------------------
// Analyzer estimate honesty (unsupported codecs excluded)
// ---------------------------------------------------------------------------

#[test]
fn analysis_estimate_excludes_undecodable_codecs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());

    // Relabel the fixture image as Crypt — a filter with no decode path in
    // any build configuration — so nothing image-based is actionable
    // anymore. (JPX, CCITT, and JBIG2 are all decodable now and cannot
    // anchor this test.)
    let mut document = Document::load(&path).expect("load fixture");
    for object in document.objects.values_mut() {
        if let Object::Stream(stream) = object {
            if stream
                .dict
                .get(b"Subtype")
                .ok()
                .and_then(|value| value.as_name().ok())
                == Some(b"Image".as_slice())
            {
                stream.dict.set("Filter", Object::Name(b"Crypt".to_vec()));
            }
        }
    }
    document.save(&path).expect("save relabeled fixture");

    let analysis = analyze_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        None,
        &noop_cancel_flag(),
        |_| {},
    )
    .expect("analysis must succeed");
    assert!(analysis
        .notices
        .iter()
        .any(|notice| notice.code == "analysis.warning.unsupportedImageCodecs"));
    // With the only image excluded, the estimate must fall to its floor band
    // instead of promising double-digit image savings.
    assert!(
        analysis.estimated_savings_percent < 10.0,
        "estimate must exclude undecodable image bytes, got {}",
        analysis.estimated_savings_percent
    );
}

#[test]
fn analysis_with_settings_context_follows_the_caller_toggles() {
    // The 0.9.0 honesty pass: with the job's live settings in hand, the
    // estimate counts only what those settings would actually do. A caller
    // that refused the CMYK conversion must not be promised the CMYK bytes
    // as savings, and their preset drives the ratio (conservative < maximum).
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());

    let plain = analyze_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        None,
        &noop_cancel_flag(),
        |_| {},
    )
    .expect("context-free analysis");
    let conservative = analyze_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        Some(&balanced_settings()),
        &noop_cancel_flag(),
        |_| {},
    )
    .expect("settings-aware analysis");

    // The fixture is DeviceRGB (no CMYK bytes to exclude), so the settings
    // context only tightens the posture — never inflates the promise.
    assert!(
        conservative.estimated_savings_percent <= plain.estimated_savings_percent + f32::EPSILON,
        "a balanced caller context must not promise more than the recommended posture: \
         {} vs {}",
        conservative.estimated_savings_percent,
        plain.estimated_savings_percent
    );

    // The percent cap resolves against this document's own edge (1600 px):
    // balanced 68% → 1100 px, visible through a settings clone.
    let mut resolved = balanced_settings();
    resolved.resolve_max_image_size_px(Some(1600));
    assert_eq!(resolved.max_image_size_px, 1100, "68% of 1600 px");
}

// ---------------------------------------------------------------------------
// Group 3 (one-dimensional) CCITT input
// ---------------------------------------------------------------------------

/// Compress a G3-encoded fixture at the given parms and return the reloaded
/// output document plus the response. The encoder flags must match the
/// declared `/DecodeParms`.
fn compress_g3_fixture(
    dir: &Path,
    name: &str,
    image: &image::GrayImage,
    parms: lopdf::Dictionary,
    byte_align: bool,
    with_eol: bool,
) -> (CompressionResponse, Document) {
    let (width, height) = image.dimensions();
    let g3 = encode_ccitt_g3_1d(image, byte_align, with_eol);
    let path = write_fixture(
        dir,
        name,
        &build_ccitt_pdf_bytes_with_parms(g3, width, height, parms),
    );

    // Absolute 1400 px cap (the pre-0.9.0 maximum default): below the
    // 1728 px input edge, so the image stays actionable, with the same
    // ~81% resample ratio these transcode fixtures were tuned against.
    // The percent table's 52% resample turns the bilevel pattern's edges
    // gray enough to fail the near-bilevel gate on some fixtures.
    let settings = no_downscale(g4_settings(), 1400);
    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        settings,
        noop_cancel_flag(),
        |_| {},
    )
    .expect("G3 compression must succeed");
    assert!(
        response.images_recompressed >= 1,
        "the G3 image must be actionable, notices: {:?}",
        response.notices
    );
    let reloaded = Document::load(&response.output_path).expect("reload output");
    (response, reloaded)
}

#[test]
fn ccitt_g3_plain_input_transcodes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let image = bilevel_scan_image(1728, 1200, FIXTURE_SEED);
    let (response, reloaded) = compress_g3_fixture(
        dir.path(),
        "g3-plain.pdf",
        &image,
        dictionary! {
            "K" => 0,
            "Columns" => 1728,
            "Rows" => 1200,
            "BlackIs1" => true,
        },
        false,
        false,
    );

    assert!(response.output_was_smaller, "G3 → G4 must shrink");
    let stream = image_streams(&reloaded)[0];
    assert!(
        matches!(stream.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"CCITTFaxDecode"),
        "decoded G3 input must be re-encoded as G4, got {:?}",
        stream.dict.get(b"Filter")
    );
    match stream.dict.get(b"DecodeParms") {
        Ok(Object::Dictionary(parms)) => {
            assert_eq!(parms.get(b"K").ok(), Some(&Object::Integer(-1)));
        }
        other => panic!("rewritten stream must carry DecodeParms, got {other:?}"),
    }
    assert!(
        extracted_text(Path::new(&response.output_path)).contains(FIXTURE_TEXT),
        "text must survive the G3 transcode"
    );
}

#[test]
fn ccitt_g3_input_without_decodeparms_transcodes() {
    // PDF defaults for an absent /DecodeParms: K = 0, no EOL, no alignment —
    // exactly the plain shape the local reader handles.
    let dir = tempfile::tempdir().expect("tempdir");
    let image = bilevel_scan_image(1728, 900, FIXTURE_SEED);
    let (_, reloaded) = compress_g3_fixture(
        dir.path(),
        "g3-noparms.pdf",
        &image,
        lopdf::Dictionary::new(),
        false,
        false,
    );

    let stream = image_streams(&reloaded)[0];
    assert!(
        matches!(stream.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"CCITTFaxDecode"),
        "default-shape G3 input must transcode, got {:?}",
        stream.dict.get(b"Filter")
    );
}

#[test]
fn ccitt_g3_byte_aligned_input_transcodes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let image = bilevel_scan_image(1728, 1200, FIXTURE_SEED);
    let (_, reloaded) = compress_g3_fixture(
        dir.path(),
        "g3-aligned.pdf",
        &image,
        dictionary! {
            "K" => 0,
            "Columns" => 1728,
            "Rows" => 1200,
            "BlackIs1" => true,
            "EncodedByteAlign" => true,
        },
        true,
        false,
    );

    assert!(
        matches!(image_streams(&reloaded)[0].dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"CCITTFaxDecode"),
        "byte-aligned G3 input must transcode"
    );
}

#[test]
fn ccitt_g3_eol_input_transcodes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let image = bilevel_scan_image(1728, 1200, FIXTURE_SEED);
    let (width, height) = image.dimensions();
    let g3 = encode_ccitt_g3_1d(&image, false, true);
    let path = write_fixture(
        dir.path(),
        "g3-eol.pdf",
        &build_ccitt_pdf_bytes_with_parms(
            g3,
            width,
            height,
            dictionary! {
                "K" => 0,
                "Columns" => 1728,
                "Rows" => 1200,
                "BlackIs1" => true,
                "EndOfLine" => true,
            },
        ),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        g4_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("EOL-marked G3 must compress");
    assert!(response.images_recompressed >= 1);

    let reloaded = Document::load(&response.output_path).expect("reload output");
    assert!(
        matches!(image_streams(&reloaded)[0].dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"CCITTFaxDecode"),
        "EOL-marked G3 input must transcode"
    );
}

#[test]
fn ccitt_g3_two_dimensional_input_stays_skipped() {
    let dir = tempfile::tempdir().expect("tempdir");
    let image = bilevel_scan_image(1728, 900, FIXTURE_SEED);
    let (width, height) = image.dimensions();
    // K > 0 selects mixed one/two-dimensional rows — deliberately unsupported;
    // the payload below is plain 1D anyway, the point is the shape gate.
    let g3 = encode_ccitt_g3_1d(&image, false, false);
    let path = write_fixture(
        dir.path(),
        "g3-2d.pdf",
        &build_ccitt_pdf_bytes_with_parms(
            g3,
            width,
            height,
            dictionary! {
                "K" => 4,
                "Columns" => 1728,
                "Rows" => 900,
                "BlackIs1" => true,
            },
        ),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        g4_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must still succeed");
    assert!(
        response.images_skipped >= 1,
        "two-dimensional G3 must stay skipped"
    );

    let reloaded = Document::load(&response.output_path).expect("reload output");
    match image_streams(&reloaded)[0].dict.get(b"DecodeParms") {
        Ok(Object::Dictionary(parms)) => {
            assert_eq!(parms.get(b"K").ok(), Some(&Object::Integer(4)));
        }
        other => panic!("skipped stream must keep its parms, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Outline (bookmark) preservation
// ---------------------------------------------------------------------------

/// Build a two-page PDF with a nested outline tree:
/// root → "Chapter One" (→ page 1) → child "Section 1.1" (→ page 2)
///      → "Chapter Two" (→ page 2).
fn build_pdf_bytes_with_outline(jpeg: Vec<u8>, width: u32, height: u32) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let image_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => width as i64,
            "Height" => height as i64,
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8,
            "Filter" => "DCTDecode",
        },
        jpeg,
    ));
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! { "F1" => font_id },
        "XObject" => dictionary! { "Im0" => image_id },
    });

    let mut page_ids = Vec::new();
    for page_number in 1..=2 {
        let content = format!(
            "q 400 0 0 300 72 400 cm /Im0 Do Q\nBT /F1 24 Tf 72 720 Td ({FIXTURE_TEXT} page {page_number}) Tj ET\n"
        );
        let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => resources_id,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        });
        page_ids.push(page_id);
    }
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => page_ids.iter().copied().map(Object::Reference).collect::<Vec<_>>(),
            "Count" => 2,
        }),
    );

    let outlines_id = doc.new_object_id();
    let section_id = doc.new_object_id();
    let chapter_two_id = doc.new_object_id();
    let chapter_one_id = doc.add_object(dictionary! {
        "Type" => "Outlines",
        "Title" => Object::string_literal("Chapter One"),
        "Parent" => outlines_id,
        "Next" => chapter_two_id,
        "First" => section_id,
        "Last" => section_id,
        "Count" => 1,
        "Dest" => vec![Object::Reference(page_ids[0]), Object::Name(b"Fit".to_vec())],
    });
    doc.objects.insert(
        section_id,
        Object::Dictionary(dictionary! {
            "Type" => "Outlines",
            "Title" => Object::string_literal("Section 1.1"),
            "Parent" => chapter_one_id,
            "Dest" => vec![Object::Reference(page_ids[1]), Object::Name(b"Fit".to_vec())],
        }),
    );
    doc.objects.insert(
        chapter_two_id,
        Object::Dictionary(dictionary! {
            "Type" => "Outlines",
            "Title" => Object::string_literal("Chapter Two"),
            "Parent" => outlines_id,
            "Prev" => chapter_one_id,
            "Dest" => vec![Object::Reference(page_ids[1]), Object::Name(b"Fit".to_vec())],
        }),
    );
    doc.objects.insert(
        outlines_id,
        Object::Dictionary(dictionary! {
            "Type" => "Outlines",
            "First" => chapter_one_id,
            "Last" => chapter_two_id,
            "Count" => 3,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
        "Outlines" => outlines_id,
        "PageMode" => "UseOutlines",
    });
    doc.trailer.set("Root", catalog_id);

    let mut bytes = Vec::new();
    doc.save_modern(&mut bytes)
        .expect("failed to save outline fixture PDF");
    bytes
}

/// Collect outline titles depth-first by walking /First and /Next from the
/// outline root. Order: parent, then its /First subtree, then /Next sibling.
fn outline_titles(document: &Document) -> Vec<String> {
    fn reference_at(dict: &lopdf::Dictionary, key: &[u8]) -> Option<lopdf::ObjectId> {
        dict.get(key)
            .ok()
            .and_then(|object| object.as_reference().ok())
    }

    fn walk(document: &Document, item: Option<lopdf::ObjectId>, titles: &mut Vec<String>) {
        let mut current = item;
        while let Some(id) = current {
            let Some(dict) = document.objects.get(&id).and_then(|o| o.as_dict().ok()) else {
                break;
            };
            if let Ok(Object::String(title, _)) = dict.get(b"Title") {
                titles.push(String::from_utf8_lossy(title).into_owned());
            }
            walk(document, reference_at(dict, b"First"), titles);
            current = reference_at(dict, b"Next");
        }
    }

    let outlines_ref = document
        .trailer
        .get(b"Root")
        .ok()
        .and_then(|object| object.as_reference().ok())
        .and_then(|id| document.objects.get(&id))
        .and_then(|object| object.as_dict().ok())
        .and_then(|catalog| catalog.get(b"Outlines").ok())
        .and_then(|object| object.as_reference().ok())
        .expect("catalog must reference /Outlines");
    let outlines = document
        .objects
        .get(&outlines_ref)
        .and_then(|object| object.as_dict().ok())
        .expect("outline root must resolve");

    let mut titles = Vec::new();
    walk(document, reference_at(outlines, b"First"), &mut titles);
    titles
}

#[test]
fn outline_survives_regular_compression() {
    let dir = tempfile::tempdir().expect("tempdir");
    let jpeg = encode_jpeg(fixture_rgb_image(1600, 1200), 95);
    let path = write_fixture(
        dir.path(),
        "outline.pdf",
        &build_pdf_bytes_with_outline(jpeg, 1600, 1200),
    );

    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        maximum_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");

    let reloaded = Document::load(&response.output_path).expect("reload output");
    assert_eq!(reloaded.get_pages().len(), 2);
    let titles = outline_titles(&reloaded);
    assert!(
        titles.contains(&"Chapter One".to_string())
            && titles.contains(&"Section 1.1".to_string())
            && titles.contains(&"Chapter Two".to_string()),
        "all outline titles must survive, got {titles:?}"
    );
}

#[test]
fn outline_survives_target_size_search() {
    let dir = tempfile::tempdir().expect("tempdir");
    let jpeg = encode_jpeg(fixture_rgb_image(1600, 1200), 95);
    let path = write_fixture(
        dir.path(),
        "outline-target.pdf",
        &build_pdf_bytes_with_outline(jpeg, 1600, 1200),
    );

    let response = compress_pdf_to_target_size(
        path.to_str().unwrap(),
        None,
        200 * 1024,
        maximum_settings(),
        noop_cancel_flag(),
        &mut |_| {},
    )
    .expect("target-size search must succeed");

    let reloaded = Document::load(&response.output_path).expect("reload output");
    assert_eq!(reloaded.get_pages().len(), 2);
    let titles = outline_titles(&reloaded);
    assert!(
        titles.contains(&"Chapter One".to_string())
            && titles.contains(&"Section 1.1".to_string())
            && titles.contains(&"Chapter Two".to_string()),
        "all outline titles must survive the search, got {titles:?}"
    );
}

// ---------------------------------------------------------------------------
// Target-size search: per-image quality allocation
// ---------------------------------------------------------------------------

#[test]
fn target_size_search_produces_reproducible_output() {
    // The per-image quality offsets are a pure function of the decoded plane,
    // so the same input and budget must produce byte-identical outputs across
    // runs — the probe-estimate and materialized-encoding paths stay in sync.
    let dir = tempfile::tempdir().expect("tempdir");
    let jpeg = encode_jpeg(fixture_rgb_image(1600, 1200), 95);
    let mut outputs = Vec::new();
    for run in 0..2 {
        let path = write_fixture(
            dir.path(),
            &format!("target-repro-{run}.pdf"),
            &build_pdf_bytes(jpeg.clone(), 1600, 1200),
        );
        let response = compress_pdf_to_target_size(
            path.to_str().unwrap(),
            None,
            250 * 1024,
            maximum_settings(),
            noop_cancel_flag(),
            &mut |_| {},
        )
        .expect("target-size search must succeed");
        outputs.push(fs::read(&response.output_path).expect("read output"));
    }

    // Identical inputs differing only in filename: the outputs' image content
    // must match. (The document ID differs per save, so compare the DCTDecode
    // payloads instead of whole files.)
    let image_payloads = |bytes: &[u8]| -> Vec<Vec<u8>> {
        Document::load_mem(bytes)
            .expect("reload output")
            .objects
            .into_values()
            .filter_map(|object| match object {
                Object::Stream(stream)
                    if matches!(stream.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"DCTDecode") =>
                {
                    Some(stream.content)
                }
                _ => None,
            })
            .collect()
    };
    assert_eq!(
        image_payloads(&outputs[0]),
        image_payloads(&outputs[1]),
        "search rounds must be deterministic"
    );
}

// ---------------------------------------------------------------------------
// Memory-peak guardrail (multi-image target-size search)
// ---------------------------------------------------------------------------

/// Read the process's peak resident set (`VmHWM`, kB) from procfs.
#[cfg(target_os = "linux")]
fn peak_resident_bytes() -> Option<u64> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmHWM:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

/// The decoded-bitmap cache is the dominant memory cost of a target-size
/// search over an image-heavy document. This guardrail pins the *peak
/// process RSS growth* of such a run: a regression that stops evicting (or
/// double-caches planes per round) blows straight through the ceiling, while
/// normal jitter from the parallel test harness stays far below it.
/// Measured ≈390 MB locally; ceiling pinned with ~5× headroom.
#[cfg(target_os = "linux")]
#[test]
fn multi_image_target_search_memory_peak_stays_bounded() {
    const GROWTH_CEILING_BYTES: u64 = 2 * 1024 * 1024 * 1024;

    let Some(before) = peak_resident_bytes() else {
        // procfs unavailable — nothing to assert.
        return;
    };

    // Ten distinct photographic pages: enough decoded planes that an
    // eviction failure would accumulate hundreds of MB per probe round.
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let mut kids = Vec::new();
    for index in 0..10u32 {
        let jpeg = encode_jpeg(
            crate::testutil::deterministic_rgb_image(1400, 1050, FIXTURE_SEED + index),
            92,
        );
        let image_id = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 1400,
                "Height" => 1050,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "Filter" => "DCTDecode",
            },
            jpeg,
        ));
        let content_id = doc.add_object(Stream::new(
            dictionary! {},
            format!("q 500 0 0 375 72 400 cm /Im{index} Do Q\n").into_bytes(),
        ));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => dictionary! {
                "XObject" => dictionary! { format!("Im{index}") => image_id },
            },
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        });
        kids.push(Object::Reference(page_id));
    }
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => 10,
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    doc.save_modern(&mut bytes)
        .expect("save multi-image fixture");

    let dir = tempfile::tempdir().expect("tempdir");
    let path = write_fixture(dir.path(), "multi-image.pdf", &bytes);
    let target = (bytes.len() as u64 / 3).max(120 * 1024);

    let response = compress_pdf_to_target_size(
        path.to_str().unwrap(),
        None,
        target,
        maximum_settings(),
        noop_cancel_flag(),
        &mut |_| {},
    )
    .expect("target-size search must succeed");

    // Sanity: the search actually had image work to do.
    assert!(response.images_recompressed >= 10);

    let after = peak_resident_bytes().expect("VmHWM must be readable after the run");
    assert!(
        after.saturating_sub(before) <= GROWTH_CEILING_BYTES,
        "search memory peak grew by {} (ceiling {}); the bitmap cache eviction is likely broken",
        crate::error::humanized_size(after.saturating_sub(before)),
        crate::error::humanized_size(GROWTH_CEILING_BYTES),
    );
}

// ---------------------------------------------------------------------------
// Quality-regression gates (PSNR)
// ---------------------------------------------------------------------------

/// Compress the single-image fixture at `preset` and return the decoded
/// output image, the response, and the PSNR against `source`.
fn compress_and_measure(
    dir: &Path,
    source: &DynamicImage,
    jpeg: &[u8],
    preset: &str,
) -> (CompressionResponse, Option<f64>) {
    let path = write_fixture(
        dir,
        "quality.pdf",
        &build_pdf_bytes(jpeg.to_vec(), 1200, 900),
    );
    // Absolute cap at the fixture's own edge: the 0.9.0 preset table
    // is percent-based (a fixed fraction of the document's largest
    // image edge), which would rescale even this modest fixture and
    // mix scaling loss into what these floors measure — the quality
    // knob only.
    let settings = no_downscale(
        CompressionSettings::from_sources(
            None,
            CompressionSettingsOverrides {
                preset: Some(preset.to_string()),
                ..Default::default()
            },
        ),
        1200,
    );
    let response = compress_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        settings,
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");

    let reloaded = Document::load(&response.output_path).expect("reload output");
    let stream = image_streams(&reloaded)[0];
    let decoded = image::load_from_memory(&stream.content)
        .unwrap_or_else(|error| panic!("output image must decode: {error}"));
    let psnr = luma_psnr_db(source, &decoded);
    (response, psnr)
}

#[test]
fn preset_quality_is_monotonic_and_above_floors() {
    // 1200×900 stays under every preset's max edge, so the only distortion
    // source is the JPEG quality knob — exactly what these floors pin down.
    let source = DynamicImage::ImageRgb8(fixture_rgb_image(1200, 900));
    let jpeg = encode_jpeg(fixture_rgb_image(1200, 900), 95);

    // Floors measured with ~3 dB headroom below typical values; a drop past
    // them means a code change made the same quality number visibly worse.
    // Floors pinned ~2 dB below the measured values on the noise fixture
    // (the PSNR worst case, re-measured for the 0.9.0 unified preset table:
    // conservative ≈ 27.4, balanced ≈ 24.7, maximum ≈ 22.5 dB at qualities
    // 72/60/46 — the pre-0.9.0 engine defaults were 82/72/58 ≈ +2.7 dB
    // higher across the board). A drop past them means a code change made
    // the same quality number visibly worse.
    let mut measured: Vec<(&str, f64)> = Vec::new();
    for (preset, floor) in [
        ("conservative", 25.5),
        ("balanced", 23.0),
        ("maximum", 20.5),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let (response, psnr) = compress_and_measure(dir.path(), &source, &jpeg, preset);
        let psnr = psnr.unwrap_or_else(|| panic!("{preset} output dimensions must match"));
        eprintln!(
            "{preset}: PSNR {psnr:.2} dB, saved {:.1}%",
            response.savings_percent
        );
        assert!(
            psnr >= floor,
            "{preset} quality regressed: PSNR {psnr:.2} dB < floor {floor} dB"
        );
        measured.push((preset, psnr));
    }

    let conservative = measured[0].1;
    let balanced = measured[1].1;
    let maximum = measured[2].1;
    assert!(
        conservative >= balanced && balanced >= maximum,
        "quality must be monotonic across presets: {measured:?}"
    );
}

/// Opt-in snapshot gate over a real-world corpus. Point
/// `PDF_COMPRESSOR_QUALITY_CORPUS` at a directory of PDFs and run this test:
/// the first run writes `quality-baseline.json` next to the corpus; later
/// runs fail when a preset's size ratio grows by >5% or its mean image PSNR
/// drops by more than 1 dB against the pinned baseline. Absent the variable
/// the test is a no-op, keeping CI deterministic and offline.
#[test]
fn real_corpus_quality_snapshot() {
    let Ok(corpus_dir) = std::env::var("PDF_COMPRESSOR_QUALITY_CORPUS") else {
        return;
    };
    let corpus = PathBuf::from(corpus_dir);
    let baseline_path = corpus.join("quality-baseline.json");

    let mut pdfs: Vec<PathBuf> = fs::read_dir(&corpus)
        .expect("corpus directory must be readable")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
        })
        .collect();
    pdfs.sort();
    assert!(!pdfs.is_empty(), "corpus contains no PDFs");

    #[derive(serde::Serialize, serde::Deserialize, Default)]
    #[serde(rename_all = "camelCase")]
    struct CorpusBaseline {
        /// file name → preset → { sizeRatio, meanPsnrDb }
        files: std::collections::BTreeMap<String, std::collections::BTreeMap<String, Entry>>,
    }

    #[derive(serde::Serialize, serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Entry {
        size_ratio: f64,
        mean_psnr_db: Option<f64>,
    }

    let baseline: Option<CorpusBaseline> = std::fs::read_to_string(&baseline_path)
        .ok()
        .map(|contents| serde_json::from_str(&contents).expect("baseline JSON must parse"));
    let mut next = CorpusBaseline::default();
    let mut regressions: Vec<String> = Vec::new();

    for pdf in &pdfs {
        let name = pdf.file_name().unwrap().to_string_lossy().into_owned();
        let original_bytes = fs::metadata(pdf).expect("stat").len() as f64;
        let input_images = decoded_image_planes(&Document::load(pdf).expect("load corpus pdf"));

        for preset in ["conservative", "balanced", "maximum"] {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = write_fixture(
                dir.path(),
                "corpus.pdf",
                &fs::read(pdf).expect("read corpus pdf"),
            );
            let settings = CompressionSettings::from_sources(
                None,
                CompressionSettingsOverrides {
                    preset: Some(preset.to_string()),
                    ..Default::default()
                },
            );
            let Ok(response) = compress_pdf_with_progress(
                path.to_str().unwrap(),
                None,
                settings,
                noop_cancel_flag(),
                |_| {},
            ) else {
                continue;
            };

            let size_ratio = response.compressed_size_bytes / original_bytes;
            let output_images =
                decoded_image_planes(&Document::load(&response.output_path).expect("reload"));
            let psnrs: Vec<f64> = input_images
                .iter()
                .zip(output_images.iter())
                .filter_map(|(source, output)| luma_psnr_db(source, output))
                .collect();
            let mean_psnr_db =
                (!psnrs.is_empty()).then(|| psnrs.iter().sum::<f64>() / psnrs.len() as f64);

            if let Some(entry) = baseline
                .as_ref()
                .and_then(|base| base.files.get(&name))
                .and_then(|presets| presets.get(preset))
            {
                if size_ratio > entry.size_ratio * 1.05 {
                    regressions.push(format!(
                        "{name}/{preset}: size ratio {size_ratio:.3} grew past baseline {:.3}",
                        entry.size_ratio
                    ));
                }
                if let (Some(now), Some(pinned)) = (mean_psnr_db, entry.mean_psnr_db) {
                    if now < pinned - 1.0 {
                        regressions.push(format!(
                            "{name}/{preset}: mean PSNR {now:.2} dB dropped below baseline {pinned:.2} dB"
                        ));
                    }
                }
            }

            next.files.entry(name.clone()).or_default().insert(
                preset.to_string(),
                Entry {
                    size_ratio,
                    mean_psnr_db,
                },
            );
        }
    }

    assert!(
        regressions.is_empty(),
        "quality regressions against the pinned baseline:\n{}",
        regressions.join("\n")
    );

    if baseline.is_none() {
        std::fs::write(
            &baseline_path,
            serde_json::to_string_pretty(&next).expect("serialize baseline"),
        )
        .expect("write baseline");
        eprintln!("wrote new quality baseline at {}", baseline_path.display());
    }
}

/// Decode every decodable image plane of a document, in object order:
/// DCTDecode streams via the `image` crate, JPXDecode streams through the
/// engine decoder when the feature is compiled in (so corpus JPX files join
/// the PSNR baseline instead of silently passing through).
fn decoded_image_planes(document: &Document) -> Vec<DynamicImage> {
    document
        .objects
        .values()
        .filter_map(|object| match object {
            Object::Stream(stream)
                if matches!(stream.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"DCTDecode") =>
            {
                image::load_from_memory(&stream.content).ok()
            }
            #[cfg(feature = "jpx")]
            Object::Stream(stream)
                if matches!(stream.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"JPXDecode") =>
            {
                super::jpx::decode_jpx_stream(stream, true, None).ok()
            }
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Review regressions (2026-09 external audit)
// ---------------------------------------------------------------------------

/// Default-settings helper for the review regressions.
fn review_settings() -> CompressionSettings {
    CompressionSettings::from_sources(None, CompressionSettingsOverrides::default())
}

/// Save a fixture with a large compressible Info blob so a run always has
/// something to win (the output is only written when it beats the original).
fn save_review_input(document: &mut Document, path: &Path) {
    let info = document.add_object(dictionary! {
        "Producer" => Object::string_literal("review fixture ".repeat(5000)),
    });
    document.trailer.set("Info", info);
    document
        .save_modern(&mut fs::File::create(path).expect("create fixture"))
        .expect("save fixture");
}

fn finish_review_page(document: &mut Document, resources: lopdf::Dictionary, content: Vec<u8>) {
    let pages = document.new_object_id();
    let content_id = document.add_object(Stream::new(dictionary! {}, content));
    let page = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages,
        "Contents" => content_id,
        "Resources" => resources,
        "MediaBox" => vec![0.into(), 0.into(), 600.into(), 800.into()],
    });
    document.objects.insert(
        pages,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Count" => 1,
            "Kids" => vec![Object::Reference(page)],
        }),
    );
    let root = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    document.trailer.set("Root", root);
}

/// Two forms sharing one `/Resources` object, each drawing its own font: the
/// per-form cleanup used to delete the sibling's font (twice, in sequence).
#[test]
fn review_shared_form_resources_preserve_both_fonts() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut doc = Document::with_version("1.5");
    let f1 = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let f2 = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Courier",
    });
    let shared = doc.add_object(dictionary! { "Font" => dictionary! { "F1" => f1, "F2" => f2 } });
    let a = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 600.into(), 800.into()],
            "Resources" => shared,
        },
        b"BT /F1 24 Tf 72 700 Td (First form) Tj ET".to_vec(),
    ));
    let b = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 600.into(), 800.into()],
            "Resources" => shared,
        },
        b"BT /F2 24 Tf 72 650 Td (Second form) Tj ET".to_vec(),
    ));
    finish_review_page(
        &mut doc,
        dictionary! { "XObject" => dictionary! { "A" => a, "B" => b } },
        b"/A Do /B Do".to_vec(),
    );
    let input = dir.path().join("shared.pdf");
    save_review_input(&mut doc, &input);

    let response = compress_pdf_with_progress(
        input.to_str().unwrap(),
        None,
        review_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");

    let out = Document::load(&response.output_path).expect("output must load");
    let fonts = out
        .objects
        .values()
        .filter(|object| {
            matches!(object, Object::Dictionary(dict)
                if matches!(dict.get(b"Type"), Ok(Object::Name(kind)) if kind.as_slice() == b"Font"))
        })
        .count();
    assert_eq!(
        fonts, 2,
        "both forms draw their distinct fonts through the shared resources"
    );
}

/// A full worker queue plus cancellation used to block the producer forever
/// in `send()` — the pool must return promptly now.
#[test]
fn review_cancel_while_worker_queue_is_full_returns() {
    use std::sync::mpsc;
    use std::time::Duration;

    let flag = Arc::new(AtomicBool::new(false));
    let flag_for_pool = flag.clone();
    let (started_tx, started_rx) = mpsc::channel();
    let (finished_tx, finished_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = super::workers::run_worker_pool(
            vec![(); 32],
            2,
            4,
            &flag_for_pool,
            "review-cancel",
            |()| {
                started_tx.send(()).unwrap();
                while !flag_for_pool.load(std::sync::atomic::Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(2));
                }
            },
            |_| Ok(()),
        );
        let _ = finished_tx.send(result);
    });
    started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    flag.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(
        finished_rx.recv_timeout(Duration::from_secs(2)).is_ok(),
        "worker exited, but the producer must also unblock and let the pool return"
    );
}

/// Text after a `q…Q` font interlude keeps the font selected before the
/// save; the subsetter must collect those glyphs too.
#[cfg(feature = "subset-fonts")]
#[test]
fn review_font_after_q_restore_remains_mapped() {
    let mut doc = Document::load_mem(&crate::testutil::build_type0_pdf_bytes()).unwrap();
    let page_id = doc.get_pages()[&1];
    let resources_id = doc
        .get_object(page_id)
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"Resources")
        .unwrap()
        .as_reference()
        .unwrap();
    let second_font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    doc.get_object_mut(resources_id)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .get_mut(b"Font")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("F2", second_font);
    let stream_id = doc.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 24 Tf 72 720 Td <0022> Tj ET\nq\nBT /F2 24 Tf 72 680 Td (interlude) Tj ET\nQ\nBT 72 640 Td <0016> Tj ET\n".to_vec(),
    ));
    doc.get_object_mut(page_id)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Contents", stream_id);

    let dir = tempfile::tempdir().expect("tempdir");
    let input = dir.path().join("state.pdf");
    save_review_input(&mut doc, &input);

    let mut options = review_settings();
    options.subset_fonts = true;
    let response = compress_pdf_with_progress(
        input.to_str().unwrap(),
        None,
        options,
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(response
        .notices
        .iter()
        .any(|n| n.code == "compress.note.fontsSubsetted"));

    let out = Document::load(&response.output_path).expect("output must load");
    let descendant = out
        .objects
        .values()
        .find_map(|object| match object {
            Object::Dictionary(dict)
                if matches!(dict.get(b"Subtype"), Ok(Object::Name(sub)) if sub.as_slice() == b"CIDFontType2") =>
            {
                Some(dict)
            }
            _ => None,
        })
        .expect("descendant survives");
    let map_id = descendant
        .get(b"CIDToGIDMap")
        .unwrap()
        .as_reference()
        .unwrap();
    let map = out
        .get_object(map_id)
        .unwrap()
        .as_stream()
        .unwrap()
        .get_plain_content()
        .unwrap();
    let position = usize::from(crate::testutil::TEST_FONT_GID_D) * 2;
    let mapped = map
        .get(position..position + 2)
        .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
        .unwrap_or(0);
    assert_ne!(
        mapped, 0,
        "Q restores F1; the final D must not turn into .notdef"
    );
}

/// An SMask carrying `/Decode [1 0]` must have its opacity normalized into
/// the rewritten samples (the rebuilt mask drops the array).
#[test]
fn review_soft_mask_decode_keeps_opacity() {
    let (width, height) = (600u32, 450u32);
    let mut doc = Document::with_version("1.5");
    let mut alpha = vec![0u8; (width * height) as usize];
    for row in alpha.chunks_mut(width as usize) {
        row[(width / 2) as usize..].fill(255);
    }
    let mut mask = Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => i64::from(width),
            "Height" => i64::from(height),
            "ColorSpace" => "DeviceGray",
            "BitsPerComponent" => 8,
            "Decode" => vec![1.into(), 0.into()],
        },
        alpha,
    );
    mask.compress().unwrap();
    let mask_id = doc.add_object(mask);
    let image_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => i64::from(width),
            "Height" => i64::from(height),
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8,
            "Filter" => "DCTDecode",
            "SMask" => mask_id,
        },
        crate::testutil::encode_jpeg(crate::testutil::fixture_rgb_image(width, height), 100),
    ));
    finish_review_page(
        &mut doc,
        dictionary! { "XObject" => dictionary! { "Im" => image_id } },
        b"q 600 0 0 450 0 0 cm /Im Do Q".to_vec(),
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let input = dir.path().join("mask.pdf");
    save_review_input(&mut doc, &input);

    let response = compress_pdf_with_progress(
        input.to_str().unwrap(),
        None,
        review_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(response.images_recompressed, 1);

    let out = Document::load(&response.output_path).expect("output must load");
    let mask = out
        .objects
        .values()
        .find_map(|object| {
            let stream = object.as_stream().ok()?;
            let id = stream.dict.get(b"SMask").ok()?.as_reference().ok()?;
            out.get_object(id).ok()?.as_stream().ok()
        })
        .expect("rewritten SMask survives");
    let data = mask.get_plain_content().unwrap();
    let still_inverted = mask
        .dict
        .get(b"Decode")
        .ok()
        .and_then(|o| o.as_array().ok())
        .is_some_and(|a| a.first() == Some(&Object::Integer(1)));
    let actual_opacity = if still_inverted {
        255 - data[0]
    } else {
        data[0]
    };
    assert_eq!(
        actual_opacity, 255,
        "the visible half of the picture must stay visible"
    );
}

fn review_simple_document(text: &str) -> Document {
    let mut doc = Document::with_version("1.5");
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    finish_review_page(
        &mut doc,
        dictionary! { "Font" => dictionary! { "F1" => font } },
        format!("BT /F1 24 Tf 72 700 Td ({text}) Tj ET").into_bytes(),
    );
    doc
}

/// Two jobs exporting the same basename into one directory must not claim
/// the same output name.
#[test]
fn review_parallel_same_basename_outputs_are_distinct() {
    use std::sync::Barrier;

    let dir = tempfile::tempdir().expect("tempdir");
    let input_a_dir = dir.path().join("a");
    let input_b_dir = dir.path().join("b");
    let output_dir = dir.path().join("output");
    fs::create_dir_all(&input_a_dir).unwrap();
    fs::create_dir_all(&input_b_dir).unwrap();
    fs::create_dir_all(&output_dir).unwrap();
    let paths = [
        input_a_dir.join("report.pdf"),
        input_b_dir.join("report.pdf"),
    ];
    let mut doc_a = review_simple_document("Document from directory A");
    save_review_input(&mut doc_a, &paths[0]);
    let mut doc_b = review_simple_document("Document from directory B");
    save_review_input(&mut doc_b, &paths[1]);

    let barrier = Arc::new(Barrier::new(2));
    let results: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = paths
            .iter()
            .map(|input| {
                let mut options = review_settings();
                options.output_dir = Some(output_dir.to_str().unwrap().to_owned());
                let barrier = barrier.clone();
                scope.spawn(move || {
                    let mut waiting = true;
                    compress_pdf_with_progress(
                        input.to_str().unwrap(),
                        None,
                        options,
                        Arc::new(AtomicBool::new(false)),
                        |progress| {
                            if waiting && progress.percent == 15.0 {
                                waiting = false;
                                barrier.wait();
                            }
                        },
                    )
                    .unwrap()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });
    assert!(!results[0].output_path.is_empty() && !results[1].output_path.is_empty());
    assert_ne!(
        results[0].output_path, results[1].output_path,
        "concurrent jobs must not overwrite each other's output"
    );
}

/// G4 output must keep a white page white under an independent renderer.
#[test]
fn review_g4_output_keeps_white_page_background() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (width, height) = (1600u32, 1200u32);
    let mut doc = Document::with_version("1.5");
    let jpeg = crate::testutil::encode_gray_jpeg(
        crate::testutil::bilevel_scan_image(width, height, 11),
        100,
    );
    let image_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => i64::from(width),
            "Height" => i64::from(height),
            "ColorSpace" => "DeviceGray",
            "BitsPerComponent" => 8,
            "Filter" => "DCTDecode",
        },
        jpeg,
    ));
    finish_review_page(
        &mut doc,
        dictionary! { "XObject" => dictionary! { "Im" => image_id } },
        b"q 600 0 0 450 0 0 cm /Im Do Q".to_vec(),
    );
    let input = dir.path().join("scan.pdf");
    save_review_input(&mut doc, &input);

    let mut options = review_settings();
    options.bilevel_codec = super::BilevelCodec::CcittG4;
    let response = compress_pdf_with_progress(
        input.to_str().unwrap(),
        None,
        options,
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(response
        .notices
        .iter()
        .any(|n| n.code == "compress.note.bilevelEncoded"));

    let render = |pdf: &Path, name: &str| -> Option<u8> {
        let prefix = dir.path().join(name);
        let png = crate::testutil::render_poppler_png(
            pdf,
            &prefix,
            &["-f", "1", "-singlefile", "-r", "72", "-png"],
            &prefix.with_extension("png"),
        )?;
        image::load_from_memory(&png)
            .ok()
            .map(|raster| raster.to_luma8().get_pixel(5, 5)[0])
    };
    let (Some(before), Some(after)) = (
        render(&input, "before"),
        render(Path::new(&response.output_path), "after"),
    ) else {
        eprintln!("raster check skipped");
        return;
    };
    assert_eq!(before, after, "G4 encoding must not invert black and white");
}

/// A wrong password at the analysis entry must surface the password error
/// code (the GUI retry dialog keys on it), not a generic build error.
#[test]
fn review_wrong_password_analysis_keeps_retry_error_code() {
    let dir = tempfile::tempdir().expect("tempdir");
    let input = dir.path().join("encrypted.pdf");
    let mut doc = review_simple_document("Password retry fixture");
    doc.trailer.set(
        "ID",
        vec![
            Object::String(vec![0x11; 16], StringFormat::Hexadecimal),
            Object::String(vec![0x22; 16], StringFormat::Hexadecimal),
        ],
    );
    let version = lopdf::EncryptionVersion::V1 {
        document: &doc,
        owner_password: "owner",
        user_password: "secret",
        permissions: lopdf::Permissions::all(),
    };
    let state = lopdf::EncryptionState::try_from(version).unwrap();
    doc.encrypt(&state).unwrap();
    doc.save(&input).unwrap();

    let error = analyze_pdf_with_progress(
        input.to_str().unwrap(),
        Some("wrong"),
        None,
        &noop_cancel_flag(),
        |_| {},
    )
    .unwrap_err();
    let payload = crate::AppErrorPayload::from(error);
    assert_eq!(
        payload.code, "error.wrongPassword",
        "the password prompt only retries password-specific codes"
    );
}

#[test]
fn analysis_is_cancellable() {
    // The cancel flag is checked at entry and inside the page/object scan
    // loops: a pre-set flag aborts before any decoding work, and the error
    // is the shared cancellation taxonomy (not a generic failure).
    let dir = tempfile::tempdir().expect("tempdir");
    let jpeg = encode_jpeg(fixture_rgb_image(1600, 1200), 95);
    let path = write_fixture(
        dir.path(),
        "cancel-analysis.pdf",
        &build_pdf_bytes(jpeg, 1600, 1200),
    );

    let cancelled = Arc::new(AtomicBool::new(true));
    let error = analyze_pdf_with_progress(path.to_str().unwrap(), None, None, &cancelled, |_| {})
        .expect_err("a cancelled analysis must error");
    let payload = crate::AppErrorPayload::from(error);
    assert_eq!(payload.code, "error.cancelled");
}

/// 4-bit indexed rows of odd width end with a padding nibble that is not a
/// pixel — unpacking must skip it per row.
#[test]
fn review_indexed_odd_width_skips_each_rows_padding_nibble() {
    use std::io::Write as _;

    let raw = vec![0x01, 0x20, 0x34, 0x50];
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&raw).unwrap();
    let compressed = encoder.finish().unwrap();
    let stream = Stream::new(
        dictionary! {
            "Width" => 3,
            "Height" => 2,
            "BitsPerComponent" => 4,
            "Filter" => "FlateDecode",
        },
        compressed,
    );
    let info = super::colorspace::ImageColorSpaceInfo {
        decode: super::colorspace::DecodeColorSpace::Indexed {
            base_channels: 1,
            palette: (0..=15u8).map(|i| i * 17).collect(),
            base_icc: None,
        },
        rebuild_color_space: None,
    };
    let image = super::encode::decode_raw_image_stream(&stream, Some(&info))
        .expect("tiny indexed image decodes")
        .to_luma8();
    assert_eq!(
        image.get_pixel(0, 1)[0],
        51,
        "a 4-bit row of odd width has a padding nibble, not an extra pixel"
    );
}

// ---------------------------------------------------------------------------
// JBIG2 input decoding (hayro-jbig2, pure Rust)
// ---------------------------------------------------------------------------

/// Build a one-page PDF whose single embedded image is the committed JBIG2
/// scan (embedded organization, no `/JBIG2Globals`).
fn build_jbig2_pdf_bytes() -> Vec<u8> {
    let (width, height) = crate::testutil::jbig2_scan_dimensions();
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let image_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => width as i64,
            "Height" => height as i64,
            "BitsPerComponent" => 1,
            "Filter" => "JBIG2Decode",
        },
        crate::testutil::JBIG2_SCAN.to_vec(),
    ));
    let resources_id = doc.add_object(dictionary! {
        "XObject" => dictionary! { "Im0" => image_id },
    });
    let content_id = doc.add_object(Stream::new(
        dictionary! {},
        b"q 400 0 0 400 72 380 cm /Im0 Do Q\n".to_vec(),
    ));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => resources_id,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    // A large compressible Info blob gives the run headroom to win even if
    // the G4 re-encode lands near the (very compact) JBIG2 original.
    let info_id = doc.add_object(dictionary! {
        "Producer" => Object::string_literal("jbig2 fixture ".repeat(4000)),
    });
    doc.trailer.set("Info", info_id);

    let mut bytes = Vec::new();
    doc.save_modern(&mut bytes).expect("save JBIG2 fixture");
    bytes
}

/// The committed JBIG2 scan under settings that keep its resolution: a
/// symbol-compressed JBIG2 text page is smaller than its G4 re-encoding, so
/// the "must beat the original" rule keeps the original bytes — since the
/// 0.10.0 flip the default never worsens bilevel content (lossless G4 when
/// it wins, the original untouched when it does not). The render gate
/// anchors the claim with poppler rasters: the page must come out
/// pixel-identical.
#[test]
fn jbig2_scan_stays_untouched_by_default() {
    let dir = tempfile::tempdir().expect("tempdir");
    let input = write_fixture(dir.path(), "jbig2.pdf", &build_jbig2_pdf_bytes());
    let original_stream = {
        let document = Document::load(&input).expect("fixture must load");
        sole_image_stream(&document).content.clone()
    };

    // The fat Info blob guarantees the overall output wins, so the file is
    // written and must carry the JBIG2 stream verbatim (G4 at the full edge
    // cannot beat the symbol-compressed original, and without a resize the
    // not-smaller guard correctly declines the transcode).
    let response = compress_pdf_with_progress(
        input.to_str().unwrap(),
        None,
        no_downscale(maximum_settings(), 2339),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let image = sole_image_stream(&reloaded);
    assert!(
        matches!(image.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"JBIG2Decode"),
        "a symbol-compressed JBIG2 page that G4 cannot beat stays original, got {:?}",
        image.dict.get(b"Filter")
    );
    assert_eq!(
        image.content, original_stream,
        "the untouched JBIG2 payload must survive byte-identically"
    );

    let render = |pdf: &Path, name: &str| -> Option<DynamicImage> {
        let prefix = dir.path().join(name);
        let png = crate::testutil::render_poppler_png(
            pdf,
            &prefix,
            &["-r", "72", "-png"],
            &dir.path().join(format!("{name}-1.png")),
        )?;
        image::load_from_memory(&png).ok()
    };
    let (Some(before), Some(after)) = (
        render(&input, "jbig2-keep-before"),
        render(Path::new(&response.output_path), "jbig2-keep-after"),
    ) else {
        eprintln!("raster check skipped");
        return;
    };
    let psnr = luma_psnr_db(&before, &after).expect("page geometry matches");
    assert!(
        psnr >= 40.0,
        "the untouched page must render identically (PSNR {psnr:.2} dB)"
    );
}

/// A budget the search cannot meet with the original in place forces a
/// transcode of the JBIG2 page onto the lossless G4 exit at a collapsed
/// edge — G4 cannot beat the symbol-compressed original at the full edge,
/// so the search shrinks the edge until the G4 product fits (the bilevel
/// classification is memoized pre-resize, so the exit stays sticky across
/// rounds instead of flipping to JPEG on resampled midtones). There is no
/// license-clean JBIG2 encoder to derive a pixel reference from, so
/// poppler's rendering of the original stays the fidelity anchor (the same
/// pattern as the G4 polarity gate).
#[test]
fn jbig2_scan_transcodes_and_renders_identically() {
    let dir = tempfile::tempdir().expect("tempdir");
    let input = write_fixture(dir.path(), "jbig2.pdf", &build_jbig2_pdf_bytes());

    // Target-size mode always materializes its best result (the plain pass
    // keeps the original — see `jbig2_scan_stays_untouched_by_default`).
    let response = compress_pdf_to_target_size(
        input.to_str().unwrap(),
        None,
        32 * 1024,
        maximum_settings(),
        noop_cancel_flag(),
        &mut |_| {},
    )
    .expect("target-size search must succeed");
    assert!(
        response.images_recompressed >= 1,
        "the JBIG2 scan must be actionable, notices: {:?}",
        response.notices
    );

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let image = sole_image_stream(&reloaded);
    assert!(
        matches!(image.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"CCITTFaxDecode"),
        "the forced transcode keeps the lossless G4 exit at a collapsed edge, got {:?}",
        image.dict.get(b"Filter")
    );
    let width = match image.dict.get(b"Width") {
        Ok(Object::Integer(value)) => *value as u32,
        other => panic!("G4 stream must carry Width, got {other:?}"),
    };
    assert!(
        width < 1728,
        "the edge must have collapsed to fit the budget (width {width})"
    );
    assert!(
        image.dict.get(b"JBIG2Globals").is_err(),
        "the rebuilt stream must not keep the stale globals reference"
    );

    // Render gate: poppler decodes the original JBIG2 natively, so the
    // before/after rasters anchor the whole decode→re-encode chain.
    // (The expected filename must be `{name}-1.png` — pdftoppm without
    // -singlefile numbers pages with a dash; an earlier `with_extension`
    // typo produced `….-1.png`, which the permissive renderer gate silently
    // swallowed, so this raster check never actually ran.)
    let render = |pdf: &Path, name: &str| -> Option<DynamicImage> {
        let prefix = dir.path().join(name);
        let png = crate::testutil::render_poppler_png(
            pdf,
            &prefix,
            &["-r", "72", "-png"],
            &dir.path().join(format!("{name}-1.png")),
        )?;
        image::load_from_memory(&png).ok()
    };
    let (Some(before), Some(after)) = (
        render(&input, "jbig2-before"),
        render(Path::new(&response.output_path), "jbig2-after"),
    ) else {
        eprintln!("raster check skipped");
        return;
    };
    let psnr = luma_psnr_db(&before, &after).expect("page geometry matches");
    // The floor pins the measured quality of the budget-forced path: the
    // 729 px G4 page (pure downscaling, no codec loss) lands ≈17.6 dB
    // against the full-resolution original raster. The default path does
    // not degrade bilevel content at all — see
    // `jbig2_scan_stays_untouched_by_default`.
    assert!(
        psnr >= 17.0,
        "JBIG2 transcode must keep the page recognizable (PSNR {psnr:.2} dB)"
    );
}

/// A tight budget keeps the lossless G4 exit whenever a G4 product meets it
/// (this sparse scan fits at the full edge; denser content collapses the
/// edge first) — budget pressure must not silently fall back to lossy JPEG
/// while G4 still fits.
#[test]
fn tight_target_budget_keeps_the_lossless_g4_exit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let jpeg = crate::testutil::encode_gray_jpeg(
        crate::testutil::bilevel_scan_image(2000, 1500, FIXTURE_SEED),
        88,
    );
    let path = write_fixture(
        dir.path(),
        "bilevel-tight.pdf",
        &build_gray_pdf_bytes(jpeg, 2000, 1500),
    );

    let response = compress_pdf_to_target_size(
        path.to_str().unwrap(),
        None,
        6 * 1024,
        maximum_settings(),
        noop_cancel_flag(),
        &mut |_| {},
    )
    .expect("target-size search must succeed");
    assert!(
        (response.compressed_size_bytes as u64) <= 6 * 1024,
        "the search must meet the tight budget ({} > {})",
        response.compressed_size_bytes,
        6 * 1024
    );
    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let stream = sole_image_stream(&reloaded);
    assert!(
        matches!(stream.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"CCITTFaxDecode"),
        "a tight budget collapses the edge instead of falling back to JPEG, got {:?}",
        stream.dict.get(b"Filter")
    );
}

/// Garbage in the JBIG2 payload is a skip, never a failure — and the
/// original bytes survive untouched.
#[test]
fn jbig2_with_undecodable_payload_stays_skipped() {
    let (width, height) = crate::testutil::jbig2_scan_dimensions();
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let payload = b"garbage, not segment data".to_vec();
    let image_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => width as i64,
            "Height" => height as i64,
            "BitsPerComponent" => 1,
            "Filter" => "JBIG2Decode",
        },
        payload.clone(),
    ));
    let resources_id = doc.add_object(dictionary! {
        "XObject" => dictionary! { "Im0" => image_id },
    });
    let content_id = doc.add_object(Stream::new(
        dictionary! {},
        b"q 400 0 0 400 72 380 cm /Im0 Do Q\n".to_vec(),
    ));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => resources_id,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    let info_id = doc.add_object(dictionary! {
        "Producer" => Object::string_literal("jbig2 fixture ".repeat(4000)),
    });
    doc.trailer.set("Info", info_id);
    let mut bytes = Vec::new();
    doc.save_modern(&mut bytes).expect("save fixture");

    let dir = tempfile::tempdir().expect("tempdir");
    let input = write_fixture(dir.path(), "jbig2-garbage.pdf", &bytes);

    let response = compress_pdf_with_progress(
        input.to_str().unwrap(),
        None,
        g4_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(response.images_recompressed, 0, "garbage must skip");

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let image = sole_image_stream(&reloaded);
    assert_eq!(image.content, payload, "payload must be byte-identical");
}

/// Flate-mixed JBIG2 chains stay untouched (same rule as CCITT/JPX).
#[test]
fn jbig2_flate_mixed_chain_stays_untouched() {
    use std::io::Write as _;

    let (width, height) = crate::testutil::jbig2_scan_dimensions();
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(crate::testutil::JBIG2_SCAN).unwrap();
    let compressed = encoder.finish().unwrap();

    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let image_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => width as i64,
            "Height" => height as i64,
            "BitsPerComponent" => 1,
            "Filter" => vec![
                Object::Name(b"FlateDecode".to_vec()),
                Object::Name(b"JBIG2Decode".to_vec()),
            ],
        },
        compressed,
    ));
    let resources_id = doc.add_object(dictionary! {
        "XObject" => dictionary! { "Im0" => image_id },
    });
    let content_id = doc.add_object(Stream::new(
        dictionary! {},
        b"q 400 0 0 400 72 380 cm /Im0 Do Q\n".to_vec(),
    ));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => resources_id,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    let info_id = doc.add_object(dictionary! {
        "Producer" => Object::string_literal("jbig2 chain fixture ".repeat(4000)),
    });
    doc.trailer.set("Info", info_id);
    let mut bytes = Vec::new();
    doc.save_modern(&mut bytes).expect("save fixture");

    let dir = tempfile::tempdir().expect("tempdir");
    let input = write_fixture(dir.path(), "jbig2-mixed.pdf", &bytes);

    let response = compress_pdf_with_progress(
        input.to_str().unwrap(),
        None,
        g4_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(response.images_recompressed, 0, "mixed chains must skip");

    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let image = sole_image_stream(&reloaded);
    assert!(
        matches!(image.dict.get(b"Filter"), Ok(Object::Array(_))),
        "the mixed filter chain must survive untouched"
    );
}

// ---------------------------------------------------------------------------
// Re-review regressions (2026-09-07 external audit)
// ---------------------------------------------------------------------------

/// Default-settings helper for the re-review regressions.
fn rereview_settings() -> CompressionSettings {
    CompressionSettings::from_sources(None, CompressionSettingsOverrides::default())
}

/// A PDF large enough that unused-resource cleanup has headroom to matter.
fn rereview_save(doc: &mut Document, path: &Path) {
    let info = doc.add_object(dictionary! {
        "Producer" => Object::string_literal("rereview fixture ".repeat(5000))
    });
    doc.trailer.set("Info", info);
    doc.save_modern(&mut fs::File::create(path).unwrap())
        .unwrap();
}

/// Same as `rereview_save`, with enough compressible headroom that a JBIG2
/// → JPEG transcode run is guaranteed to write its output (a symbol-
/// compressed JBIG2 page is often smaller than any safe re-encoding, which
/// would otherwise correctly refuse to write and leave `output_path` empty).
fn rereview_save_with_headroom(doc: &mut Document, path: &Path) {
    let info = doc.add_object(dictionary! {
        "Producer" => Object::string_literal("rereview fixture ".repeat(40000))
    });
    doc.trailer.set("Info", info);
    doc.save_modern(&mut fs::File::create(path).unwrap())
        .unwrap();
}

fn rereview_add_page(
    doc: &mut Document,
    parent: lopdf::ObjectId,
    resources: Object,
    content: &[u8],
) -> lopdf::ObjectId {
    let contents = doc.add_object(Stream::new(dictionary! {}, content.to_vec()));
    doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => parent, "Contents" => contents,
        "Resources" => resources, "MediaBox" => vec![0.into(), 0.into(), 600.into(), 450.into()],
    })
}

fn rereview_finish_pages(doc: &mut Document, pages: lopdf::ObjectId, kids: Vec<lopdf::ObjectId>) {
    doc.objects.insert(
        pages,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Count" => kids.len() as i64,
            "Kids" => kids.into_iter().map(Object::Reference).collect::<Vec<_>>(),
        }),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", catalog);
}

fn rereview_one_image_page(doc: &mut Document, image_id: lopdf::ObjectId) {
    let pages = doc.new_object_id();
    let page = rereview_add_page(
        doc,
        pages,
        Object::Dictionary(dictionary! { "XObject" => dictionary! { "Im" => image_id } }),
        b"q 600 0 0 450 0 0 cm /Im Do Q",
    );
    rereview_finish_pages(doc, pages, vec![page]);
}

/// Rasterize page `page` of a PDF through the strict renderer gate and load
/// the PNG as RGB — a renderer failure fails the test (see
/// `testutil::render_poppler_png`).
fn rereview_render(pdf: &Path, dir: &Path, prefix: &str, page: usize) -> image::RgbImage {
    let target = dir.join(prefix);
    let page = page.to_string();
    crate::testutil::render_poppler_png(
        pdf,
        &target,
        &["-f", &page, "-singlefile", "-r", "72", "-png"],
        &target.with_extension("png"),
    )
    .expect("raster check must run where poppler is available");
    image::open(target.with_extension("png")).unwrap().to_rgb8()
}

/// A page inheriting `/Resources` from the `/Pages` node counts as a full
/// user of that shared dictionary: cleaning it from a sibling's usage alone
/// deleted the inheriting page's font and erased its text.
#[test]
fn rereview_inherited_resources_preserve_sibling_font() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut doc = Document::with_version("1.7");
    let f1 = doc.add_object(
        dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" },
    );
    let f2 = doc.add_object(
        dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Courier" },
    );
    let shared = doc.add_object(dictionary! { "Font" => dictionary! { "F1" => f1, "F2" => f2 } });
    let pages = doc.new_object_id();
    let a = rereview_add_page(
        &mut doc,
        pages,
        Object::Reference(shared),
        b"BT /F1 24 Tf 72 300 Td (Explicit resources) Tj ET",
    );
    let b = rereview_add_page(
        &mut doc,
        pages,
        Object::Null,
        b"BT /F2 24 Tf 72 300 Td (Inherited resources) Tj ET",
    );
    doc.get_object_mut(b)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .remove(b"Resources");
    rereview_finish_pages(&mut doc, pages, vec![a, b]);
    doc.get_object_mut(pages)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Resources", shared);
    let input = dir.path().join("input.pdf");
    rereview_save(&mut doc, &input);
    let before = rereview_render(&input, dir.path(), "before", 2);
    let dark_before = before.pixels().filter(|p| p.0[0] < 100).count();
    assert!(dark_before > 0, "inherited font must draw in the input");
    let response = compress_pdf_with_progress(
        input.to_str().unwrap(),
        None,
        rereview_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    let after = rereview_render(Path::new(&response.output_path), dir.path(), "after", 2);
    let dark_after = after.pixels().filter(|p| p.0[0] < 100).count();
    assert_eq!(
        dark_after, dark_before,
        "a page inheriting the cleaned resources still uses its Courier font"
    );
}

/// An unsafe page's forms nest more forms; the protection scan must recurse
/// — a shared resources object reachable only through an inner form keeps
/// everything.
#[test]
fn rereview_nested_form_on_unsafe_page_preserves_shared_font() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut doc = Document::with_version("1.7");
    let f1 = doc.add_object(
        dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" },
    );
    let f2 = doc.add_object(
        dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Courier" },
    );
    let shared = doc.add_object(dictionary! { "Font" => dictionary! { "F1" => f1, "F2" => f2 } });
    let inner = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form", "Resources" => shared,
            "BBox" => vec![0.into(), 0.into(), 600.into(), 450.into()],
        },
        b"BT /F2 24 Tf 72 300 Td (Nested form text) Tj ET".to_vec(),
    ));
    let outer = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form",
            "Resources" => dictionary! { "XObject" => dictionary! { "Inner" => inner } },
            "BBox" => vec![0.into(), 0.into(), 600.into(), 450.into()],
        },
        b"/Inner Do".to_vec(),
    ));
    let pattern = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "Pattern", "PatternType" => 1, "PaintType" => 1, "TilingType" => 1,
            "BBox" => vec![0.into(), 0.into(), 10.into(), 10.into()], "XStep" => 10, "YStep" => 10,
            "Resources" => dictionary! {},
        },
        b"0 0 1 rg 0 0 5 5 re f".to_vec(),
    ));
    let pages = doc.new_object_id();
    let a = rereview_add_page(
        &mut doc,
        pages,
        Object::Reference(shared),
        b"BT /F1 24 Tf 72 300 Td (First page text) Tj ET",
    );
    let b = rereview_add_page(
        &mut doc,
        pages,
        Object::Dictionary(dictionary! {
            "XObject" => dictionary! { "Outer" => outer }, "Pattern" => dictionary! { "P0" => pattern },
        }),
        b"/Outer Do",
    );
    rereview_finish_pages(&mut doc, pages, vec![a, b]);
    let input = dir.path().join("input.pdf");
    rereview_save(&mut doc, &input);
    let before = rereview_render(&input, dir.path(), "before", 2);
    assert!(
        before.pixels().any(|p| p.0.iter().any(|&v| v < 100)),
        "input text must render"
    );
    let response = compress_pdf_with_progress(
        input.to_str().unwrap(),
        None,
        rereview_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    let after = rereview_render(Path::new(&response.output_path), dir.path(), "after", 2);
    let dark_before = before.pixels().filter(|p| p.0[0] < 100).count();
    let dark_after = after.pixels().filter(|p| p.0[0] < 100).count();
    assert_eq!(
        dark_after, dark_before,
        "an unwalked nested form still draws Courier through the shared resources"
    );
}

/// A soft mask carrying `/Matte` premultiplies the color plane; the rewrite
/// has no un-premultiply step, so the whole image stays untouched instead of
/// compositing the matted colors a second time.
#[test]
fn rereview_soft_mask_matte_keeps_composited_color() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut doc = Document::with_version("1.7");
    let (width, height) = (1200u32, 900u32);
    let mut mask = Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => i64::from(width), "Height" => i64::from(height),
            "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8, "Matte" => vec![1.into(), 1.into(), 1.into()],
        },
        vec![128; (width * height) as usize],
    );
    mask.compress().unwrap();
    let mask_id = doc.add_object(mask);
    let pixels: Vec<u8> = (0..width * height).flat_map(|_| [128, 255, 128]).collect();
    let image_id = doc.add_object(Stream::new(dictionary! {
        "Type" => "XObject", "Subtype" => "Image", "Width" => i64::from(width), "Height" => i64::from(height),
        "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "SMask" => mask_id,
    }, pixels));
    rereview_one_image_page(&mut doc, image_id);
    let input = dir.path().join("input.pdf");
    rereview_save(&mut doc, &input);
    let response = compress_pdf_with_progress(
        input.to_str().unwrap(),
        None,
        rereview_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(
        response.images_recompressed, 0,
        "a Matte-carrying soft mask must keep the image untouched"
    );
    assert_eq!(response.images_skipped, 1);
    let before = rereview_render(&input, dir.path(), "before", 1);
    let after = rereview_render(Path::new(&response.output_path), dir.path(), "after", 1);
    let original = before.get_pixel(300, 225).0;
    let rewritten = after.get_pixel(300, 225).0;
    assert!(
        original
            .iter()
            .zip(rewritten)
            .all(|(&a, b)| a.abs_diff(b) <= 3),
        "the untouched image must render identically (before {original:?}, after {rewritten:?})"
    );
}

/// A single-component JPX stream under `/ColorSpace [/Indexed /DeviceRGB …]`
/// holds palette indices, not gray levels — the decoder must expand the
/// palette before re-encoding.
#[cfg(feature = "jpx")]
#[test]
fn rereview_jpx_indexed_color_space_keeps_palette() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut doc = Document::with_version("1.7");
    let palette: Vec<u8> = (0..256).flat_map(|_| [255, 0, 0]).collect();
    let image_id = doc.add_object(Stream::new(dictionary! {
        "Type" => "XObject", "Subtype" => "Image", "Width" => 1200, "Height" => 900, "BitsPerComponent" => 8,
        "Filter" => "JPXDecode", "ColorSpace" => vec![
            Object::Name(b"Indexed".to_vec()), Object::Name(b"DeviceRGB".to_vec()), 255.into(),
            Object::string_literal(palette),
        ],
    }, include_bytes!("../../assets/jpx-indexed.jp2").to_vec()));
    rereview_one_image_page(&mut doc, image_id);
    let input = dir.path().join("input.pdf");
    rereview_save(&mut doc, &input);
    let before = rereview_render(&input, dir.path(), "before", 1);
    assert_eq!(
        before.get_pixel(300, 225).0,
        [255, 0, 0],
        "PDF ColorSpace makes every index red"
    );
    let response = compress_pdf_with_progress(
        input.to_str().unwrap(),
        None,
        rereview_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(
        response.images_recompressed, 1,
        "the indexed JPX must transcode"
    );
    let after = rereview_render(Path::new(&response.output_path), dir.path(), "after", 1);
    let original = before.get_pixel(300, 225).0;
    let rewritten = after.get_pixel(300, 225).0;
    assert!(
        original.iter().zip(rewritten).all(|(&a, b)| a.abs_diff(b) <= 3),
        "JPX samples must be expanded through the PDF palette before JPEG encoding (got {rewritten:?})"
    );
}

/// `/DecodeParms << /JBIG2Globals N 0 R >>` is the standard parameter
/// location: the globals must reach the decoder and the page must transcode.
#[test]
fn rereview_jbig2_standard_decodeparms_globals_is_actionable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut doc = Document::with_version("1.7");
    let globals = include_bytes!("../../assets/jbig2-globals.bin");
    let page = include_bytes!("../../assets/jbig2-page.bin");
    let reference = hayro_jbig2::Image::new_embedded(page, Some(globals))
        .expect("JBIG2 global and page segments must parse");
    let (width, height) = crate::testutil::jbig2_scan_dimensions();
    assert_eq!((reference.width(), reference.height()), (width, height));
    let globals_id = doc.add_object(Stream::new(dictionary! {}, globals.to_vec()));
    let image_id = doc.add_object(Stream::new(dictionary! {
        "Type" => "XObject", "Subtype" => "Image", "Width" => i64::from(width), "Height" => i64::from(height),
        "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray", "Filter" => "JBIG2Decode",
        "DecodeParms" => dictionary! { "JBIG2Globals" => globals_id },
    }, page.to_vec()));
    rereview_one_image_page(&mut doc, image_id);
    let input = dir.path().join("input.pdf");
    rereview_save_with_headroom(&mut doc, &input);
    let before = rereview_render(&input, dir.path(), "before", 1);
    assert!(
        before.pixels().any(|p| p.0[0] < 100),
        "the standard JBIG2 PDF must render text"
    );
    // Target-size mode always materializes its best result — the plain pass
    // would correctly refuse to write for this small a fixture (a symbol-
    // compressed JBIG2 page is often smaller than any safe re-encoding).
    let mut settings = rereview_settings();
    settings.max_image_size_px = 1600;
    let response = compress_pdf_to_target_size(
        input.to_str().unwrap(),
        None,
        30_000, // well under the ~46 KiB JBIG2 original
        settings,
        noop_cancel_flag(),
        &mut |_| {},
    )
    .expect("target-size compression must succeed");
    assert_eq!(
        response.images_recompressed, 1,
        "standard /DecodeParms /JBIG2Globals must reach the decoder, notices: {:?}",
        response.notices
    );
    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let image = sole_image_stream(&reloaded);
    assert!(
        matches!(image.dict.get(b"Filter"), Ok(Object::Name(name)) if name.as_slice() == b"CCITTFaxDecode"),
        "the globals-backed scan must transcode to lossless G4 (0.10.0 default), got {:?}",
        image.dict.get(b"Filter")
    );
}

/// An ExtGState `/Font [fontRef size]` entry re-selects the current font;
/// the subsetter must track it like a `Tf`, or the glyphs shown after the
/// `gs` fall out of the subset.
#[cfg(feature = "subset-fonts")]
#[test]
fn rereview_extgstate_font_selection_preserves_glyph() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut doc = Document::load_mem(&crate::testutil::build_type0_pdf_bytes()).unwrap();
    let page_id = doc.get_pages()[&1];
    let resources_id = doc
        .get_object(page_id)
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"Resources")
        .unwrap()
        .as_reference()
        .unwrap();
    let resources = doc.get_object(resources_id).unwrap().as_dict().unwrap();
    let type0_id = resources
        .get(b"Font")
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"F1")
        .unwrap()
        .as_reference()
        .unwrap();
    let helvetica = doc.add_object(
        dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" },
    );
    let state = doc.add_object(dictionary! {
        "Type" => "ExtGState", "Font" => vec![Object::Reference(type0_id), 24.into()]
    });
    let resources = doc
        .get_object_mut(resources_id)
        .unwrap()
        .as_dict_mut()
        .unwrap();
    resources
        .get_mut(b"Font")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("F2", helvetica);
    resources.set("ExtGState", dictionary! { "GS1" => state });
    let content = doc.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 24 Tf 72 720 Td <0022> Tj ET\nBT /F2 24 Tf 72 680 Td (interlude) Tj ET\n/GS1 gs\nBT 72 640 Td <0016> Tj ET\n".to_vec(),
    ));
    doc.get_object_mut(page_id)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Contents", content);
    let input = dir.path().join("input.pdf");
    rereview_save(&mut doc, &input);
    rereview_render(&input, dir.path(), "before", 1);
    let mut settings = rereview_settings();
    settings.subset_fonts = true;
    let response = compress_pdf_with_progress(
        input.to_str().unwrap(),
        None,
        settings,
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(response
        .notices
        .iter()
        .any(|n| n.code == "compress.note.fontsSubsetted"));
    rereview_render(Path::new(&response.output_path), dir.path(), "after", 1);
    let output = Document::load(&response.output_path).unwrap();
    let descendant = output
        .objects
        .values()
        .find_map(|o| {
            let d = o.as_dict().ok()?;
            (d.get(b"Subtype").ok()?.as_name().ok()? == b"CIDFontType2").then_some(d)
        })
        .unwrap();
    let map_id = descendant
        .get(b"CIDToGIDMap")
        .unwrap()
        .as_reference()
        .unwrap();
    let map = output
        .get_object(map_id)
        .unwrap()
        .as_stream()
        .unwrap()
        .get_plain_content()
        .unwrap();
    let position = usize::from(crate::testutil::TEST_FONT_GID_D) * 2;
    let gid = map
        .get(position..position + 2)
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
        .unwrap_or(0);
    assert_ne!(
        gid, 0,
        "gs restores the Type0 font and the last D must remain in the subset"
    );
}

/// A four-channel `/Decode` on a CMYK JPEG applies to the samples before
/// their RGB conversion, and the rebuilt three-channel stream must not
/// inherit the eight-element array.
#[cfg(feature = "cmyk-cms")]
#[test]
fn rereview_cmyk_jpeg_decode_array_keeps_rendered_colors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut doc = Document::with_version("1.7");
    let (width, height) = (1200u32, 900u32);
    let plane = cmyk_fidelity_plane(width, height);
    let jpeg = encode_adobe_ycck_jpeg(&plane, width, height, 100);
    let image_id = doc.add_object(Stream::new(dictionary! {
        "Type" => "XObject", "Subtype" => "Image", "Width" => i64::from(width), "Height" => i64::from(height),
        "BitsPerComponent" => 8, "ColorSpace" => "DeviceCMYK", "Filter" => "DCTDecode",
        "Decode" => vec![1.into(), 0.into(), 1.into(), 0.into(), 1.into(), 0.into(), 1.into(), 0.into()],
    }, jpeg));
    rereview_one_image_page(&mut doc, image_id);
    let input = dir.path().join("input.pdf");
    rereview_save(&mut doc, &input);
    let mut settings = rereview_settings();
    settings.cmyk_conversion = true;
    settings.image_quality = 95;
    let response = compress_pdf_with_progress(
        input.to_str().unwrap(),
        None,
        settings,
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(
        response.images_recompressed, 1,
        "the CMYK JPEG must transcode"
    );
    let reloaded = Document::load(&response.output_path).expect("output must be a valid PDF");
    let image = sole_image_stream(&reloaded);
    assert!(
        image.dict.get(b"Decode").is_err(),
        "the rebuilt RGB stream must not keep the CMYK /Decode array"
    );
    let before = rereview_render(&input, dir.path(), "before", 1);
    let after = rereview_render(Path::new(&response.output_path), dir.path(), "after", 1);
    let mse = before
        .as_raw()
        .iter()
        .zip(after.as_raw())
        .map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
        .sum::<f64>()
        / before.as_raw().len() as f64;
    let psnr = 10.0 * (255.0f64 * 255.0 / mse).log10();
    assert!(
        psnr >= 25.0,
        "CMYK /Decode must be applied to four samples before RGB conversion (PSNR {psnr:.2} dB)"
    );
}

// ---------------------------------------------------------------------------
// Bytes-twin parity (0.11.x analyze_pdf_bytes_with_progress)
// ---------------------------------------------------------------------------

#[test]
fn analyze_bytes_twin_matches_path_entry() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fresh_fixture(dir.path());
    let bytes = fs::read(&path).expect("fixture bytes");

    let via_path = analyze_pdf_with_progress(
        path.to_str().unwrap(),
        None,
        None,
        &noop_cancel_flag(),
        |_| {},
    )
    .expect("path analysis must succeed");
    let via_bytes =
        analyze_pdf_bytes_with_progress(&bytes, None, None, &noop_cancel_flag(), |_| {})
            .expect("bytes analysis must succeed");

    // Serialize both responses: a field-by-field pin without PartialEq on
    // the wire model — any drift between the twins shows up as a JSON diff.
    assert_eq!(
        serde_json::to_string(&via_path).expect("serialize path response"),
        serde_json::to_string(&via_bytes).expect("serialize bytes response"),
        "the bytes twin must classify and estimate identically to the path entry"
    );
}

#[test]
fn analyze_bytes_twin_honors_cancel_before_work() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bytes = fs::read(fresh_fixture(dir.path())).expect("fixture bytes");
    let cancelled = Arc::new(AtomicBool::new(true));
    let error = analyze_pdf_bytes_with_progress(&bytes, None, None, &cancelled, |_| {})
        .expect_err("pre-cancelled analyze must fail");
    assert!(matches!(error, AppError::Cancelled(_)));
}

#[test]
fn analyze_bytes_twin_rejects_garbage_as_pdf_build() {
    let error = analyze_pdf_bytes_with_progress(
        b"definitely not a pdf",
        None,
        None,
        &noop_cancel_flag(),
        |_| {},
    )
    .expect_err("garbage bytes must fail analysis");
    assert!(
        matches!(error, AppError::PdfBuild(_)),
        "unparseable bytes map to PdfBuild, got {error:?}"
    );
}

// ---------------------------------------------------------------------------
// 1.0 post-review P1 & resource/font graph fidelity regressions (poppler-gated)
// ---------------------------------------------------------------------------

fn assert_renders_match(before: &image::RgbImage, after: &image::RgbImage, max_mean_abs: f64) {
    assert_eq!(before.dimensions(), after.dimensions(), "page geometry");
    let total_diff: u64 = before
        .as_raw()
        .iter()
        .zip(after.as_raw())
        .map(|(&a, &b)| u64::from(a.abs_diff(b)))
        .sum();
    let mean_abs = total_diff as f64 / before.as_raw().len() as f64;
    assert!(
        mean_abs <= max_mean_abs,
        "rendered output diverged: mean abs RGB diff {mean_abs:.3} > {max_mean_abs}"
    );
}

#[test]
fn p1_content_operation_budget_avoids_amplification() {
    let mut doc = Document::with_version("1.5");
    let pages = doc.new_object_id();
    let mut bomb = Stream::new(dictionary! {}, b"q\nQ\n".repeat(500_000));
    let _ = bomb.compress();
    let content_id = doc.add_object(bomb);
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => content_id,
        "Resources" => dictionary! {}, "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
    });
    rereview_finish_pages(&mut doc, pages, vec![page]);
    let mut bytes = Vec::new();
    doc.save_modern(&mut bytes).expect("save bomb fixture");

    let analysis = analyze_pdf_bytes_with_progress(&bytes, None, None, &noop_cancel_flag(), |_| {})
        .expect("analysis must complete cleanly under op budget");
    assert_eq!(analysis.page_count, 1);
    assert!(
        analysis
            .notices
            .iter()
            .any(|n| n.code == "analysis.warning.textExtractionFallback"),
        "over-budget content stream must report extraction fallback"
    );
}

#[test]
fn p1_legal_ff_whitespace_preserves_trailing_fonts_and_render() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut doc = Document::with_version("1.5");
    let f1 = doc.add_object(
        dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" },
    );
    let f2 = doc.add_object(
        dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Courier" },
    );
    let pages = doc.new_object_id();
    let page = rereview_add_page(
        &mut doc,
        pages,
        Object::Dictionary(dictionary! { "Font" => dictionary! { "F1" => f1, "F2" => f2 } }),
        b"BT /F1 24 Tf 30 120 Td (BEFORE) Tj ET\n\x0cBT /F2 24 Tf 30 60 Td (AFTER) Tj ET\n",
    );
    rereview_finish_pages(&mut doc, pages, vec![page]);
    let input = dir.path().join("legal-ff.pdf");
    rereview_save_with_headroom(&mut doc, &input);

    let response = compress_pdf_with_progress(
        input.to_str().unwrap(),
        None,
        rereview_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(response.output_was_smaller);

    let before = rereview_render(&input, dir.path(), "before", 1);
    let after = rereview_render(Path::new(&response.output_path), dir.path(), "after", 1);
    assert_renders_match(&before, &after, 0.0);
}

#[cfg(feature = "subset-fonts")]
#[test]
fn p1_indirect_annots_preserves_resources_and_glyphs() {
    for mode in ["resources", "glyphs"] {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut doc = Document::load_mem(&crate::testutil::build_type0_pdf_bytes())
            .expect("load type0 fixture");
        let page_id = *doc.get_pages().values().next().unwrap();
        let page_dict = doc.get_object(page_id).unwrap().as_dict().unwrap().clone();
        let resources_id = page_dict.get(b"Resources").unwrap().as_reference().unwrap();
        let helvetica = doc.add_object(
            dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" },
        );
        doc.get_object_mut(resources_id)
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .get_mut(b"Font")
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .set("F2", helvetica);
        let page_content = doc.add_object(Stream::new(
            dictionary! {},
            b"BT /F1 36 Tf 30 120 Td <0016> Tj ET".to_vec(),
        ));
        let ap_bytes: &[u8] = if mode == "resources" {
            b"BT /F2 36 Tf 20 15 Td (STAMP) Tj ET"
        } else {
            b"BT /F1 36 Tf 20 15 Td <0022> Tj ET"
        };
        let ap_stream = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 140.into(), 70.into()],
                "Resources" => resources_id,
            },
            ap_bytes.to_vec(),
        ));
        let annot = doc.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "Stamp",
            "Rect" => vec![20.into(), 20.into(), 160.into(), 90.into()],
            "F" => 4,
            "AP" => dictionary! { "N" => ap_stream },
        });
        let annots_array = doc.add_object(Object::Array(vec![Object::Reference(annot)]));
        let page_mut = doc.get_object_mut(page_id).unwrap().as_dict_mut().unwrap();
        page_mut.set("Contents", page_content);
        page_mut.set("Annots", annots_array);

        let input = dir.path().join(format!("indirect-annots-{mode}.pdf"));
        rereview_save_with_headroom(&mut doc, &input);
        let mut settings = rereview_settings();
        settings.subset_fonts = true;
        let response = compress_pdf_with_progress(
            input.to_str().unwrap(),
            None,
            settings,
            noop_cancel_flag(),
            |_| {},
        )
        .expect("compression must succeed");
        assert!(response.output_was_smaller);
        assert!(
            !response
                .notices
                .iter()
                .any(|n| n.code == "compress.note.fontsSubsetted"),
            "indirect /Annots with /AP must abort font subsetting"
        );
        let before = rereview_render(&input, dir.path(), "before", 1);
        let after = rereview_render(Path::new(&response.output_path), dir.path(), "after", 1);
        assert_renders_match(&before, &after, 0.0);
    }
}

#[cfg(feature = "subset-fonts")]
#[test]
fn p1_shared_descendant_font_subsets_both_type0_consumers() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut doc =
        Document::load_mem(&crate::testutil::build_type0_pdf_bytes()).expect("load type0 fixture");
    let page_id = *doc.get_pages().values().next().unwrap();
    let resources_id = doc
        .get_object(page_id)
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"Resources")
        .unwrap()
        .as_reference()
        .unwrap();
    let f1_id = doc
        .get_object(resources_id)
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"Font")
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"F1")
        .unwrap()
        .as_reference()
        .unwrap();
    let f2_dict = doc.get_object(f1_id).unwrap().as_dict().unwrap().clone();
    let f2_id = doc.add_object(f2_dict);
    doc.get_object_mut(resources_id)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .get_mut(b"Font")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("F2", f2_id);
    let content = doc.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 36 Tf 30 120 Td <0016> Tj ET BT /F2 36 Tf 90 120 Td <0022> Tj ET".to_vec(),
    ));
    doc.get_object_mut(page_id)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Contents", content);

    let input = dir.path().join("shared-descendant.pdf");
    rereview_save(&mut doc, &input);
    let mut settings = rereview_settings();
    settings.subset_fonts = true;
    let response = compress_pdf_with_progress(
        input.to_str().unwrap(),
        None,
        settings,
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(
        response
            .notices
            .iter()
            .any(|n| n.code == "compress.note.fontsSubsetted"),
        "shared descendant should still subset cleanly"
    );
    let before = rereview_render(&input, dir.path(), "before", 1);
    let after = rereview_render(Path::new(&response.output_path), dir.path(), "after", 1);
    assert_renders_match(&before, &after, 0.0);
}

#[cfg(feature = "subset-fonts")]
#[test]
fn p1_form_inherited_font_keeps_glyph_in_subset() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut doc =
        Document::load_mem(&crate::testutil::build_type0_pdf_bytes()).expect("load type0 fixture");
    let page_id = *doc.get_pages().values().next().unwrap();
    let resources_id = doc
        .get_object(page_id)
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"Resources")
        .unwrap()
        .as_reference()
        .unwrap();
    let form_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 240.into(), 200.into()],
            "Resources" => dictionary! {},
        },
        b"BT 90 120 Td <0022> Tj ET".to_vec(),
    ));
    doc.get_object_mut(resources_id)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("XObject", dictionary! { "Fm" => form_id });
    let content = doc.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 36 Tf 30 120 Td <0016> Tj ET /Fm Do".to_vec(),
    ));
    doc.get_object_mut(page_id)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Contents", content);

    let input = dir.path().join("form-inherited-font.pdf");
    rereview_save(&mut doc, &input);
    let mut settings = rereview_settings();
    settings.subset_fonts = true;
    let response = compress_pdf_with_progress(
        input.to_str().unwrap(),
        None,
        settings,
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert!(
        response
            .notices
            .iter()
            .any(|n| n.code == "compress.note.fontsSubsetted"),
        "form with inherited font should still subset cleanly"
    );
    let before = rereview_render(&input, dir.path(), "before", 1);
    let after = rereview_render(Path::new(&response.output_path), dir.path(), "after", 1);
    assert_renders_match(&before, &after, 0.0);
}

#[test]
fn p1_smask_drawn_directly_survives_parent_recompression() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut doc = Document::with_version("1.5");
    let (w, h) = (256usize, 256usize);
    let mask: Vec<u8> = (0..h).flat_map(|_| (0..w).map(|x| x as u8)).collect();
    let rgb: Vec<u8> = (0..h)
        .flat_map(|y| (0..w).flat_map(move |x| [x as u8, y as u8, 120u8]))
        .collect();
    let mask_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => 256, "Height" => 256,
            "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8,
        },
        mask,
    ));
    let color_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => 256, "Height" => 256,
            "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8,
            "SMask" => mask_id,
        },
        rgb,
    ));
    let pages = doc.new_object_id();
    let page = rereview_add_page(
        &mut doc,
        pages,
        Object::Dictionary(dictionary! {
            "XObject" => dictionary! { "Color" => color_id, "MaskView" => mask_id }
        }),
        b"q 256 0 0 256 0 0 cm /Color Do Q q 256 0 0 256 260 0 cm /MaskView Do Q",
    );
    doc.get_object_mut(page)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("MediaBox", vec![0.into(), 0.into(), 520.into(), 260.into()]);
    rereview_finish_pages(&mut doc, pages, vec![page]);

    let input = dir.path().join("smask-drawn-directly.pdf");
    rereview_save(&mut doc, &input);
    let response = compress_pdf_with_progress(
        input.to_str().unwrap(),
        None,
        rereview_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(response.images_recompressed, 1);

    let before = rereview_render(&input, dir.path(), "before", 1);
    let after = rereview_render(Path::new(&response.output_path), dir.path(), "after", 1);
    // Right half is the directly drawn MaskView — must be bit-identical.
    for y in 0..before.height() {
        for x in 260..before.width() {
            assert_eq!(
                before.get_pixel(x, y),
                after.get_pixel(x, y),
                "MaskView pixel ({x}, {y}) must survive parent SMask rewrite"
            );
        }
    }
    assert_renders_match(&before, &after, 2.0);
}

#[cfg(feature = "ccitt")]
#[test]
fn p1_g4_inverted_decode_renders_identically() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut doc = Document::with_version("1.5");
    let (w, h) = (512usize, 256usize);
    let raw: Vec<u8> = (0..h)
        .flat_map(|_| (0..w).map(|x| if (x / 16) % 2 == 1 { 255 } else { 0 }))
        .collect();
    let image_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => 512, "Height" => 256,
            "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8,
            "Decode" => vec![1.into(), 0.into()],
        },
        raw,
    ));
    let pages = doc.new_object_id();
    let page = rereview_add_page(
        &mut doc,
        pages,
        Object::Dictionary(dictionary! { "XObject" => dictionary! { "Im" => image_id } }),
        b"q 512 0 0 256 0 0 cm /Im Do Q",
    );
    doc.get_object_mut(page)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("MediaBox", vec![0.into(), 0.into(), 512.into(), 256.into()]);
    rereview_finish_pages(&mut doc, pages, vec![page]);
    let input = dir.path().join("g4-inverted-decode.pdf");
    rereview_save(&mut doc, &input);

    let mut settings = rereview_settings();
    settings.max_image_size_px = 512;
    settings.max_image_size_percent = None;
    settings.grayscale = true;
    settings.bilevel_codec = crate::pdf::BilevelCodec::CcittG4;
    let response = compress_pdf_with_progress(
        input.to_str().unwrap(),
        None,
        settings,
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(response.images_recompressed, 1);
    let reloaded = Document::load(&response.output_path).unwrap();
    let rebuilt = sole_image_stream(&reloaded);
    assert!(
        rebuilt.dict.get(b"Decode").is_err(),
        "G4 rebuilt stream must strip inherited /Decode"
    );

    let before = rereview_render(&input, dir.path(), "before", 1);
    let after = rereview_render(Path::new(&response.output_path), dir.path(), "after", 1);
    assert_renders_match(&before, &after, 0.0);
}

#[test]
fn p1_indexed_decode_preserves_palette_index_rendering() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut doc = Document::with_version("1.5");
    let image_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => 512, "Height" => 256, "BitsPerComponent" => 8,
            "ColorSpace" => vec![
                Object::Name(b"Indexed".to_vec()),
                Object::Name(b"DeviceGray".to_vec()),
                Object::Integer(1),
                Object::String(vec![0x20, 0xB4], lopdf::StringFormat::Hexadecimal),
            ],
            "Decode" => vec![1.into(), 0.into()],
        },
        vec![0u8; 512 * 256],
    ));
    rereview_one_image_page(&mut doc, image_id);
    let input = dir.path().join("indexed-decode.pdf");
    rereview_save_with_headroom(&mut doc, &input);

    let response = compress_pdf_with_progress(
        input.to_str().unwrap(),
        None,
        rereview_settings(),
        noop_cancel_flag(),
        |_| {},
    )
    .expect("compression must succeed");
    assert_eq!(
        response.images_recompressed, 0,
        "non-default Indexed /Decode must stay untouched"
    );

    let before = rereview_render(&input, dir.path(), "before", 1);
    let after = rereview_render(Path::new(&response.output_path), dir.path(), "after", 1);
    assert_renders_match(&before, &after, 0.0);
}

#[cfg(feature = "subset-fonts")]
#[test]
fn sec2_pattern_and_extgstate_smask_opt_out_of_cleanup_and_subsetting() {
    for mode in ["pattern_in_form", "extgstate_smask"] {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut doc = Document::load_mem(&crate::testutil::build_type0_pdf_bytes())
            .expect("load type0 fixture");
        let page_id = *doc.get_pages().values().next().unwrap();
        let resources_id = doc
            .get_object(page_id)
            .unwrap()
            .as_dict()
            .unwrap()
            .get(b"Resources")
            .unwrap()
            .as_reference()
            .unwrap();
        let unused_font = doc.add_object(
            dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Courier" },
        );
        doc.get_object_mut(resources_id)
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .get_mut(b"Font")
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .set("F2", unused_font);

        if mode == "pattern_in_form" {
            let pattern = doc.add_object(Stream::new(
                dictionary! {
                    "Type" => "Pattern", "PatternType" => 1, "PaintType" => 1,
                    "TilingType" => 1, "BBox" => vec![0.into(), 0.into(), 50.into(), 50.into()],
                    "XStep" => 50, "YStep" => 50, "Resources" => resources_id,
                },
                b"BT /F1 18 Tf 0 10 Td <0022> Tj ET".to_vec(),
            ));
            let form = doc.add_object(Stream::new(
                dictionary! {
                    "Type" => "XObject", "Subtype" => "Form",
                    "BBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
                    "Resources" => dictionary! { "Pattern" => dictionary! { "P1" => pattern } },
                },
                b"q /Pattern cs /P1 scn 0 0 100 100 re f Q".to_vec(),
            ));
            doc.get_object_mut(resources_id)
                .unwrap()
                .as_dict_mut()
                .unwrap()
                .set("XObject", dictionary! { "Fm" => form });
            let content = doc.add_object(Stream::new(
                dictionary! {},
                b"BT /F1 36 Tf 30 120 Td <0016> Tj ET /Fm Do".to_vec(),
            ));
            doc.get_object_mut(page_id)
                .unwrap()
                .as_dict_mut()
                .unwrap()
                .set("Contents", content);
        } else {
            let mask_group = doc.add_object(Stream::new(
                dictionary! {
                    "Type" => "XObject", "Subtype" => "Form",
                    "BBox" => vec![0.into(), 0.into(), 240.into(), 200.into()],
                    "Group" => dictionary! { "S" => "Transparency", "CS" => "DeviceGray" },
                    "Resources" => resources_id,
                },
                b"BT /F1 36 Tf 90 120 Td <0022> Tj ET".to_vec(),
            ));
            let gs = doc.add_object(dictionary! {
                "Type" => "ExtGState",
                "SMask" => dictionary! { "S" => "Luminosity", "G" => mask_group },
            });
            doc.get_object_mut(resources_id)
                .unwrap()
                .as_dict_mut()
                .unwrap()
                .set("ExtGState", dictionary! { "GS1" => gs });
            let content = doc.add_object(Stream::new(
                dictionary! {},
                b"q /GS1 gs 0 0 240 200 re f Q BT /F1 36 Tf 30 120 Td <0016> Tj ET".to_vec(),
            ));
            doc.get_object_mut(page_id)
                .unwrap()
                .as_dict_mut()
                .unwrap()
                .set("Contents", content);
        }

        let input = dir.path().join(format!("sec2-{mode}.pdf"));
        rereview_save_with_headroom(&mut doc, &input);
        let mut settings = rereview_settings();
        settings.subset_fonts = true;
        let response = compress_pdf_with_progress(
            input.to_str().unwrap(),
            None,
            settings,
            noop_cancel_flag(),
            |_| {},
        )
        .expect("compression must succeed");
        assert!(
            !response
                .notices
                .iter()
                .any(|n| n.code == "compress.note.fontsSubsetted"),
            "{mode}: must conservatively skip font subsetting"
        );
        assert!(
            !response
                .notices
                .iter()
                .any(|n| n.code == "compress.note.resourcesCleaned"),
            "{mode}: must conservatively skip resource cleanup"
        );
        let before = rereview_render(&input, dir.path(), "before", 1);
        let after = rereview_render(Path::new(&response.output_path), dir.path(), "after", 1);
        assert_renders_match(&before, &after, 0.0);
    }
}
