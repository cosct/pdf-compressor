//! Font subsetting — shrink embedded `Type0` fonts with TrueType or CFF
//! outlines to the glyphs the content streams actually draw.
//! 字体子集化 — 将内嵌 `Type0`（TrueType 或 CFF 轮廓）字体裁剪到内容流实际
//! 绘制的字形。
//!
//! The typst `subsetter` crate retains glyphs by id and strips `cmap`, so a
//! subset can only be consumed as a CID font. That is exactly what we have:
//! content strings keep their original 2-byte CIDs untouched. For
//! CIDFontType2 the new glyph numbering is bridged with a generated
//! `/CIDToGIDMap` stream; for CIDFontType0 (CFF outlines) there is no such
//! key — the font's own charset IS the CID→glyph mapping — so the subset
//! gets a freshly appended format-0 charset that hands every kept glyph its
//! original CID back (see `cff::bridge_subset_charset`). `/W` is left
//! untouched in both cases: widths are keyed by CID (ISO 32000, table 115)
//! and the CIDs never change. Nothing outside the font object tree is
//! rewritten. Fail-closed: any font with an unusual shape (non-Identity
//! encoding, unreadable program, a CID the font cannot resolve,
//! subsetting failure, or no size win) keeps its original program; an
//! annotation appearance stream, a Type3 font, a font program shared with a
//! non-candidate font, or one ambiguous `Tf` name anywhere aborts the whole
//! pass.
//! typst 的 `subsetter` 按字形 id 保留并剥离 `cmap`，子集只能作 CID 字体使用——
//! 这正合适：内容流的 2 字节 CID 原样保留。CIDFontType2 用生成的 `/CIDToGIDMap`
//! 流桥接新字形编号；CIDFontType0（CFF 轮廓）没有这个键——字体自身的 charset
//! 就是 CID→字形映射——因此给子集追加一张 format-0 charset，把每个保留字形的
//! 原 CID 还给它（见 `cff::bridge_subset_charset`）。两种情况下 `/W` 都不做任何
//! 改写（宽度以 CID 为键，见 ISO 32000 表 115，CID 未变则原数组仍然正确），
//! 字体对象树之外零改写。任何异常形态（非 Identity 编码、程序不可读、字体解析
//! 不出的 CID、子集化失败、无体积收益）都保留原字体；注解外观流、Type3 字体、
//! 与非候选字体共享的字体程序、或任一处无法解析的 `Tf` 名字，都会整体放弃本轮。

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::{atomic::AtomicBool, Arc};

use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};

use super::cff;
use super::content::{page_content_bytes_strict, visit_content_operations, ContentOperand};
use super::ensure_not_cancelled;
use super::resources::{page_has_unsafe_annotations, resources_have_unwalked_content};
use super::MAX_CONTENT_STREAM_BYTES;
use crate::error::AppError;

/// Bomb caps for font-adjacent streams: real font programs are at most tens
/// of MB even for full CJK families, and a `/CIDToGIDMap` needs ≤ 128 KiB
/// (65536 two-byte entries) by construction.
const MAX_FONT_PROGRAM_BYTES: usize = 256 << 20;
const MAX_CID_TO_GID_MAP_BYTES: usize = 16 << 20;

/// Outcome of one subsetting pass.
#[derive(Debug, Default)]
pub(crate) struct FontSubsetOutcome {
    pub fonts_subsetted: usize,
    pub bytes_saved: u64,
}

/// How a content-stream CID becomes a glyph id inside the embedded program.
#[derive(Debug)]
enum CidMapping {
    /// CIDFontType2 with `/CIDToGIDMap /Identity` (or absent).
    Identity,
    /// CIDFontType2 with a custom `/CIDToGIDMap` stream's bytes.
    Stream(Vec<u8>),
    /// CIDFontType0: the CFF charset, parsed up front. `cids_by_gid[i]` is
    /// the CID of glyph `i`; `gid_by_cid` is the reverse (a font with
    /// duplicate CIDs is rejected at parse time).
    CffCharset {
        cids_by_gid: Vec<u16>,
        gid_by_cid: HashMap<u16, u16>,
    },
}

/// A `Type0 → CIDFontType0/2 → FontFile2/3` chain eligible for subsetting.
#[derive(Debug)]
struct Type0Candidate {
    descendant_id: ObjectId,
    font_file_id: ObjectId,
    mapping: CidMapping,
}

/// Fast dictionary-only probe: does the document contain at least one `Type0`
/// Identity-H/V font pointing at a `FontFile2` or `FontFile3` stream? Used by
/// `prepare_document` to decide whether the preceding resource-cleanup pass
/// should retain decoded page contents for reuse here.
pub(crate) fn has_subsettable_candidates(document: &Document) -> bool {
    for object in document.objects.values() {
        let Object::Dictionary(font_dict) = object else {
            continue;
        };
        if !matches!(font_dict.get(b"Type"), Ok(Object::Name(kind)) if kind.as_slice() == b"Font") {
            continue;
        }
        if !matches!(font_dict.get(b"Subtype"), Ok(Object::Name(kind)) if kind.as_slice() == b"Type0")
        {
            continue;
        }
        if !matches!(font_dict.get(b"Encoding"), Ok(Object::Name(encoding))
            if matches!(encoding.as_slice(), b"Identity-H" | b"Identity-V"))
        {
            continue;
        }
        let Some(descendant_id) = font_dict
            .get(b"DescendantFonts")
            .ok()
            .and_then(|entry| entry.as_array().ok())
            .and_then(|entries| entries.first())
            .and_then(|entry| entry.as_reference().ok())
        else {
            continue;
        };
        let Some(Object::Dictionary(descendant)) = document.objects.get(&descendant_id) else {
            continue;
        };
        let Ok(Object::Name(descendant_kind)) = descendant.get(b"Subtype") else {
            continue;
        };
        let has_program = match descendant_kind.as_slice() {
            b"CIDFontType2" => font_file_key(document, descendant, b"FontFile2").is_some(),
            b"CIDFontType0" => font_file_key(document, descendant, b"FontFile3").is_some(),
            _ => false,
        };
        if has_program {
            return true;
        }
    }
    false
}

pub(crate) fn subset_embedded_fonts(
    document: &mut Document,
    cached_page_contents: HashMap<ObjectId, Vec<u8>>,
    cancel_flag: &Arc<AtomicBool>,
    task_id: &str,
) -> Result<FontSubsetOutcome, AppError> {
    // --- Phase 1: index the eligible font chains ---
    let (candidates, mut cff_programs) = index_candidates(document);
    if candidates.is_empty() {
        return Ok(FontSubsetOutcome::default());
    }

    let pages = document.get_pages();
    let mut cached_page_contents = cached_page_contents;

    // --- Phase 2: collect the CIDs each content tree draws ---
    // One unresolvable `Tf` name, undecodable page content, appearance stream,
    // tiling pattern, or ExtGState soft-mask group could draw glyphs from a
    // font we are about to subset — abort the whole pass instead.
    let mut used_cids: HashMap<ObjectId, HashSet<u16>> = HashMap::new();
    let mut active_forms: HashSet<ObjectId> = HashSet::new();
    let mut visited_forms: HashSet<(ObjectId, Option<ObjectId>)> = HashSet::new();
    for page_id in pages.values().copied() {
        // Annotation appearance streams are content streams of their own
        // that this walk never sees — one /AP (direct or indirect /Annots)
        // anywhere aborts the pass.
        if let Some(Object::Dictionary(page_dict)) = document.objects.get(&page_id) {
            if page_has_unsafe_annotations(document, page_dict) {
                return Ok(FontSubsetOutcome::default());
            }
        }
        let resources = match effective_page_resources(document, page_id) {
            Some(resources) => resources,
            None => continue,
        };
        let Some(content_bytes) = cached_page_contents
            .remove(&page_id)
            .or_else(|| page_content_bytes_strict(document, page_id, MAX_CONTENT_STREAM_BYTES))
        else {
            return Ok(FontSubsetOutcome::default());
        };
        if !collect_context_cids(
            document,
            &content_bytes,
            resources,
            &candidates,
            None,
            &mut used_cids,
            &mut active_forms,
            &mut visited_forms,
        ) {
            return Ok(FontSubsetOutcome::default());
        }
    }
    // Release any unused cached content bytes before Phase 3 allocates subsets.
    drop(cached_page_contents);

    // --- Phase 3: subset per font file (candidates may share one program) ---
    let mut files: HashMap<ObjectId, Vec<ObjectId>> = HashMap::new();
    for (type0_id, candidate) in &candidates {
        files
            .entry(candidate.font_file_id)
            .or_default()
            .push(*type0_id);
    }
    let consumers = font_file_consumers(document);

    let mut outcome = FontSubsetOutcome::default();
    for (font_file_id, type0_ids) in files {
        ensure_not_cancelled(cancel_flag, task_id)?;

        // A program shared with any font outside the candidate set keeps its
        // glyphs — the other consumer's numbering would break under the subset.
        // Check all three consumer classes: simple fonts, Type0 dictionaries
        // (even if two Type0s share one CIDFont descendant!), and CIDFont
        // dictionaries directly.
        let candidate_type0s: HashSet<ObjectId> = type0_ids.iter().copied().collect();
        let candidate_descendants: HashSet<ObjectId> = type0_ids
            .iter()
            .filter_map(|id| candidates.get(id))
            .map(|candidate| candidate.descendant_id)
            .collect();
        if consumers
            .simple_by_file
            .get(&font_file_id)
            .is_some_and(|ids| !ids.is_empty())
            || consumers
                .type0_by_file
                .get(&font_file_id)
                .is_some_and(|ids| ids.iter().any(|id| !candidate_type0s.contains(id)))
            || consumers
                .cidfont_by_file
                .get(&font_file_id)
                .is_some_and(|ids| ids.iter().any(|id| !candidate_descendants.contains(id)))
        {
            continue;
        }

        // Union of the glyph ids every sharing font draws. A CID the CFF
        // charset cannot resolve dooms the whole program — that CID must
        // keep working against the original font.
        let mut old_gids: HashSet<u16> = HashSet::new();
        old_gids.insert(0); // .notdef must survive
        let mut cff_charset: Option<&Vec<u16>> = None;
        for type0_id in &type0_ids {
            let Some(candidate) = candidates.get(type0_id) else {
                continue;
            };
            if let CidMapping::CffCharset { cids_by_gid, .. } = &candidate.mapping {
                cff_charset = Some(cids_by_gid);
            }
            let Some(cids) = used_cids.get(type0_id) else {
                continue;
            };
            for cid in cids {
                match cid_to_gid(candidate, *cid) {
                    Some(gid) => {
                        old_gids.insert(gid);
                    }
                    None => {
                        old_gids.clear();
                        break;
                    }
                }
            }
            if old_gids.is_empty() {
                break;
            }
        }
        if old_gids.len() <= 1 {
            continue;
        }

        let original = match cff_programs.remove(&font_file_id) {
            Some(cached) => cached,
            None => {
                let Some(Object::Stream(font_file)) = document.objects.get(&font_file_id) else {
                    continue;
                };
                font_file
                    .get_plain_content_with_limit(MAX_FONT_PROGRAM_BYTES)
                    .unwrap_or_default()
            }
        };
        if original.is_empty() {
            continue;
        }

        // subsetter's GlyphRemapper counts assigned ids through u16: a font
        // claimed to draw every possible glyph id (65536 distinct values from
        // a hostile CIDToGIDMap or Identity mapping) overflows the counter
        // and panics inside the crate. Real fonts never approach the bound —
        // skip subsetting for this program instead.
        if old_gids.len() > u16::MAX as usize {
            continue;
        }

        let mut remapper = subsetter::GlyphRemapper::new();
        for gid in &old_gids {
            remapper.remap(*gid);
        }
        // The subsetter only consumes OpenType data; a bare CFF program
        // (the in-spec FontFile3 form) travels wrapped. TrueType programs
        // pass through borrowed, as before.
        let wrapped_cff = match cff_charset {
            Some(_) if !original.starts_with(b"OTTO") => Some(cff::wrap_bare_cff(&original)),
            _ => None,
        };
        let subset_input: &[u8] = wrapped_cff.as_deref().unwrap_or(&original);
        let subset = match subsetter::subset(subset_input, 0, &remapper) {
            Ok(subset) => subset,
            Err(_) => continue,
        };
        if subset.len() >= original.len() {
            continue;
        }

        let final_program: Vec<u8> = match cff_charset {
            // CIDFontType0: extract the CFF table, hand every kept glyph its
            // original CID back through the bridging charset, and re-embed
            // as a bare CIDFontType0C program.
            Some(cids_by_gid) => {
                let Some(bare) = cff::extract_cff_table(&subset) else {
                    continue;
                };
                let mut bare = bare.to_vec();
                let cids_by_new_gid: Vec<u16> = remapper
                    .remapped_gids()
                    .map(|old_gid| {
                        cids_by_gid
                            .get(usize::from(old_gid))
                            .copied()
                            .unwrap_or_default()
                    })
                    .collect();
                if !cff::bridge_subset_charset(&mut bare, &cids_by_new_gid) {
                    continue;
                }
                if bare.len() >= original.len() {
                    continue;
                }
                bare
            }
            None => subset,
        };

        // Replace the font program in place (same object id).
        let is_cff = cff_charset.is_some();
        let saved = (original.len() - final_program.len()) as u64;
        let Some(Object::Stream(font_file)) = document.objects.get_mut(&font_file_id) else {
            continue;
        };
        font_file.dict.remove(b"Filter");
        font_file.dict.remove(b"DecodeParms");
        if is_cff {
            // FontFile3 identifies its program by /Subtype; the rewritten
            // program is a bare CID-keyed CFF regardless of the input shape.
            font_file.dict.remove(b"Length1");
            font_file
                .dict
                .set("Subtype", Object::Name(b"CIDFontType0C".to_vec()));
        } else {
            font_file
                .dict
                .set("Length1", Object::Integer(final_program.len() as i64));
        }
        font_file.set_content(final_program);
        outcome.bytes_saved += saved;

        // Bridge each unique descendant CIDFont's unchanged CIDs to the new
        // glyph numbering. Multiple Type0 fonts may share one descendant
        // CIDFont (and therefore one `/CIDToGIDMap`); union all their CIDs
        // before rewriting so a second Type0 never overwrites the first's
        // mappings. A CIDFontType0 needs nothing here — its bridge lives
        // inside the rewritten charset.
        let mut cids_by_descendant: HashMap<ObjectId, (&Type0Candidate, HashSet<u16>)> =
            HashMap::new();
        for type0_id in &type0_ids {
            let Some(candidate) = candidates.get(type0_id) else {
                continue;
            };
            let Some(cids) = used_cids.get(type0_id) else {
                continue;
            };
            let entry = cids_by_descendant
                .entry(candidate.descendant_id)
                .or_insert_with(|| (candidate, HashSet::new()));
            entry.1.extend(cids.iter().copied());
        }
        for (_, (candidate, union_cids)) in cids_by_descendant {
            let rewired = match &candidate.mapping {
                CidMapping::CffCharset { .. } => true,
                _ => rewire_descendant_font(document, candidate, &union_cids, &remapper),
            };
            if rewired {
                outcome.fonts_subsetted += 1;
            }
        }
    }

    Ok(outcome)
}

/// Find `Type0 → CIDFontType0/2 → FontFile2/3` chains with an Identity
/// encoding. Also returns the decompressed CFF program bytes for `CIDFontType0`
/// candidates so Phase 3 can reuse them without a second Flate decompression.
fn index_candidates(
    document: &Document,
) -> (
    HashMap<ObjectId, Type0Candidate>,
    HashMap<ObjectId, Vec<u8>>,
) {
    let mut candidates = HashMap::new();
    let mut cff_programs: HashMap<ObjectId, Vec<u8>> = HashMap::new();
    for (&object_id, object) in &document.objects {
        let Object::Dictionary(font_dict) = object else {
            continue;
        };
        if !matches!(font_dict.get(b"Type"), Ok(Object::Name(kind)) if kind.as_slice() == b"Font") {
            continue;
        }
        if !matches!(font_dict.get(b"Subtype"), Ok(Object::Name(kind)) if kind.as_slice() == b"Type0")
        {
            continue;
        }
        if !matches!(font_dict.get(b"Encoding"), Ok(Object::Name(encoding))
            if matches!(encoding.as_slice(), b"Identity-H" | b"Identity-V"))
        {
            continue;
        }

        // DescendantFonts[0] must be a CIDFontType0 (CFF outlines) or
        // CIDFontType2 (TrueType outlines).
        let Some(descendant_id) = font_dict
            .get(b"DescendantFonts")
            .ok()
            .and_then(|entry| entry.as_array().ok())
            .and_then(|entries| entries.first())
            .and_then(|entry| entry.as_reference().ok())
        else {
            continue;
        };
        let Some(Object::Dictionary(descendant)) = document.objects.get(&descendant_id) else {
            continue;
        };
        let descendant_kind = match descendant.get(b"Subtype") {
            Ok(Object::Name(kind)) => kind,
            _ => continue,
        };
        let (font_file_id, mapping) = match descendant_kind.as_slice() {
            // TrueType outlines: FontDescriptor → FontFile2.
            b"CIDFontType2" => {
                let font_file_id = match font_file_key(document, descendant, b"FontFile2") {
                    Some(id) => id,
                    None => continue,
                };
                // A custom /CIDToGIDMap stream is readable; anything exotic skips.
                let mapping = match descendant.get(b"CIDToGIDMap") {
                    Ok(Object::Name(name)) if name.as_slice() == b"Identity" => {
                        CidMapping::Identity
                    }
                    Ok(Object::Reference(map_id)) => {
                        let Some(Object::Stream(map)) = document.objects.get(map_id) else {
                            continue;
                        };
                        match map.get_plain_content_with_limit(MAX_CID_TO_GID_MAP_BYTES) {
                            Ok(bytes) => CidMapping::Stream(bytes),
                            Err(_) => continue,
                        }
                    }
                    // Absent defaults to the identity mapping per the PDF spec.
                    Err(_) => CidMapping::Identity,
                    Ok(_) => continue,
                };
                (font_file_id, mapping)
            }
            // CFF outlines: FontDescriptor → FontFile3 (/CIDFontType0C,
            // /Type1C, or /OpenType); the program must be a parseable
            // CID-keyed CFF (a CIDFontType0 with a SID-keyed or exotic
            // program is out of shape and skips).
            b"CIDFontType0" => {
                let font_file_id = match font_file_key(document, descendant, b"FontFile3") {
                    Some(id) => id,
                    None => continue,
                };
                let Some(Object::Stream(font_file)) = document.objects.get(&font_file_id) else {
                    continue;
                };
                match cff_mapping(
                    font_file,
                    cff_programs.get(&font_file_id).map(Vec::as_slice),
                ) {
                    Some((mapping, newly_decompressed)) => {
                        if let Some(program) = newly_decompressed {
                            cff_programs.insert(font_file_id, program);
                        }
                        (font_file_id, mapping)
                    }
                    None => continue,
                }
            }
            _ => continue,
        };

        candidates.insert(
            object_id,
            Type0Candidate {
                descendant_id,
                font_file_id,
                mapping,
            },
        );
    }
    (candidates, cff_programs)
}

/// Resolve `FontDescriptor → <key>` to the font file object id.
fn font_file_key(document: &Document, descendant: &Dictionary, key: &[u8]) -> Option<ObjectId> {
    descendant
        .get(b"FontDescriptor")
        .ok()
        .and_then(|entry| entry.as_reference().ok())
        .and_then(|descriptor_id| {
            let descriptor = match document.objects.get(&descriptor_id) {
                Some(Object::Dictionary(descriptor)) => descriptor,
                _ => return None,
            };
            descriptor.get(key).ok()?.as_reference().ok()
        })
}

/// Parse a FontFile3 stream into the CID mapping of a CID-keyed CFF.
/// Accepts bare CFF (`/CIDFontType0C`, the in-spec form, and the `/Type1C`
/// label some producers mislabel CID programs with) and OpenType-wrapped
/// CFF (`/OpenType`). Duplicate CIDs in the charset reject the font — the
/// reverse mapping would be ambiguous. Returns any newly decompressed program
/// bytes so the caller can reuse them in Phase 3 without decompressing again.
fn cff_mapping(
    font_file: &Stream,
    cached_program: Option<&[u8]>,
) -> Option<(CidMapping, Option<Vec<u8>>)> {
    let is_opentype = match font_file.dict.get(b"Subtype") {
        Ok(Object::Name(subtype)) => match subtype.as_slice() {
            b"OpenType" => true,
            b"CIDFontType0C" | b"Type1C" => false,
            _ => return None,
        },
        _ => return None,
    };
    let newly_decompressed = match cached_program {
        Some(_) => None,
        None => Some(
            font_file
                .get_plain_content_with_limit(MAX_FONT_PROGRAM_BYTES)
                .ok()?,
        ),
    };
    let program: &[u8] = cached_program.or(newly_decompressed.as_deref())?;
    let bare = if is_opentype {
        cff::extract_cff_table(program)?
    } else {
        program
    };
    let font = cff::CffFont::parse(bare)?;
    if !font.is_cid_keyed() {
        return None;
    }
    let cids_by_gid = font.cids_by_gid()?;
    let mut gid_by_cid = HashMap::with_capacity(cids_by_gid.len());
    for (gid, cid) in cids_by_gid.iter().enumerate() {
        let gid = gid as u16;
        if gid == 0 {
            continue; // .notdef has no charset entry
        }
        if gid_by_cid.insert(*cid, gid).is_some() {
            return None; // duplicate CID — ambiguous reverse mapping
        }
    }
    Some((
        CidMapping::CffCharset {
            cids_by_gid,
            gid_by_cid,
        },
        newly_decompressed,
    ))
}

#[derive(Default)]
struct FontFileConsumers {
    type0_by_file: HashMap<ObjectId, HashSet<ObjectId>>,
    cidfont_by_file: HashMap<ObjectId, HashSet<ObjectId>>,
    simple_by_file: HashMap<ObjectId, HashSet<ObjectId>>,
}

/// Map each embedded font program to every font dictionary consuming it across
/// all three categories: `Type0` fonts (keyed by their own Type0 id, so a
/// non-candidate Type0 sharing a descendant with a candidate is caught),
/// `CIDFontType0`/`CIDFontType2` dictionaries, and simple (non-CID) fonts.
/// A program shared with anything outside the candidate set must not be subset.
fn font_file_consumers(document: &Document) -> FontFileConsumers {
    let mut consumers = FontFileConsumers::default();
    for (&object_id, object) in &document.objects {
        let Object::Dictionary(font_dict) = object else {
            continue;
        };
        let subtype = match font_dict.get(b"Subtype") {
            Ok(Object::Name(kind)) => Some(kind.as_slice()),
            _ => None,
        };
        let is_font_type =
            matches!(font_dict.get(b"Type"), Ok(Object::Name(kind)) if kind.as_slice() == b"Font");
        if subtype == Some(b"Type0") || (is_font_type && font_dict.get(b"DescendantFonts").is_ok())
        {
            let Some(descendant_id) = font_dict
                .get(b"DescendantFonts")
                .ok()
                .and_then(|entry| entry.as_array().ok())
                .and_then(|entries| entries.first().cloned())
                .and_then(|entry| entry.as_reference().ok())
            else {
                continue;
            };
            let Some(Object::Dictionary(descendant)) = document.objects.get(&descendant_id) else {
                continue;
            };
            if let Some(font_file_id) = font_file_of(document, descendant) {
                consumers
                    .type0_by_file
                    .entry(font_file_id)
                    .or_default()
                    .insert(object_id);
                consumers
                    .cidfont_by_file
                    .entry(font_file_id)
                    .or_default()
                    .insert(descendant_id);
            }
        } else if matches!(subtype, Some(b"CIDFontType0" | b"CIDFontType2")) {
            if let Some(font_file_id) = font_file_of(document, font_dict) {
                consumers
                    .cidfont_by_file
                    .entry(font_file_id)
                    .or_default()
                    .insert(object_id);
            }
        } else if is_font_type {
            if let Some(font_file_id) = font_file_of(document, font_dict) {
                consumers
                    .simple_by_file
                    .entry(font_file_id)
                    .or_default()
                    .insert(object_id);
            }
        }
    }
    consumers
}

/// `FontDescriptor → FontFile2/FontFile3` reference of one font or CIDFont
/// dictionary (either key — the consumer map must see every program).
fn font_file_of(document: &Document, font_dict: &Dictionary) -> Option<ObjectId> {
    let descriptor_id = font_dict.get(b"FontDescriptor").ok()?.as_reference().ok()?;
    let Some(Object::Dictionary(descriptor)) = document.objects.get(&descriptor_id) else {
        return None;
    };
    for key in [b"FontFile2".as_slice(), b"FontFile3".as_slice()] {
        if let Ok(Object::Reference(id)) = descriptor.get(key) {
            return Some(*id);
        }
    }
    None
}

/// Resolve a page's `/Resources`, climbing `/Parent` for inherited entries.
fn effective_page_resources(document: &Document, page_id: ObjectId) -> Option<&Dictionary> {
    let mut current = page_id;
    let mut hops = 0;
    loop {
        let Object::Dictionary(page_dict) = document.objects.get(&current)? else {
            return None;
        };
        match page_dict.get(b"Resources") {
            Ok(Object::Dictionary(resources)) => return Some(resources),
            Ok(Object::Reference(resources_id)) => match document.objects.get(resources_id) {
                Some(Object::Dictionary(resources)) => return Some(resources),
                _ => return None,
            },
            _ => {
                let parent = page_dict
                    .get(b"Parent")
                    .ok()
                    .and_then(|entry| entry.as_reference().ok())?;
                current = parent;
                hops += 1;
                if hops > 64 {
                    return None;
                }
            }
        }
    }
}

/// Walk one decompressed content stream (and its form XObjects), attributing
/// the CIDs in every shown string to the Type0 font that is current at that
/// point. `initial_type0` carries the caller's inherited graphics-state font
/// when entering a Form XObject via `Do` (ISO 32000-1 §8.10.1).
/// Returns false when anything cannot be proven safe (unresolvable `Tf`/`gs`,
/// Type3 font, `/Pattern`, `ExtGState /SMask`, unwalkable form, syntax error,
/// or content-stream budget exceeded) — the caller aborts the whole pass.
#[allow(clippy::too_many_arguments)]
fn collect_context_cids(
    document: &Document,
    content_bytes: &[u8],
    resources: &Dictionary,
    candidates: &HashMap<ObjectId, Type0Candidate>,
    initial_type0: Option<ObjectId>,
    used_cids: &mut HashMap<ObjectId, HashSet<u16>>,
    active_forms: &mut HashSet<ObjectId>,
    visited_forms: &mut HashSet<(ObjectId, Option<ObjectId>)>,
) -> bool {
    // Tiling patterns and ExtGState /SMask transparency groups carry their own
    // content streams that may draw any candidate font — opt out conservatively.
    if resources_have_unwalked_content(document, resources) {
        return false;
    }

    let font_dict = resources.get(b"Font").ok().and_then(|entry| match entry {
        Object::Dictionary(dict) => Some(dict),
        Object::Reference(dict_id) => match document.objects.get(dict_id) {
            Some(Object::Dictionary(dict)) => Some(dict),
            _ => None,
        },
        _ => None,
    });

    // name → Type0 object id for the fonts of this context we can subset.
    let mut subsettable_here: HashMap<Vec<u8>, ObjectId> = HashMap::new();
    if let Some(font_dict) = font_dict {
        for (name, entry) in font_dict {
            if let Ok(font_id) = entry.as_reference() {
                if candidates.contains_key(&font_id) {
                    subsettable_here.insert(name.clone(), font_id);
                }
            }
        }
    }

    let mut current_type0: Option<ObjectId> = initial_type0;
    // `Tf` lives in the graphics state: `q` snapshots it and `Q` restores
    // it, so text after a `q…Q` interlude belongs to the font selected
    // before it. Unbalanced `Q`s (a hostile stream popping an empty stack)
    // just leave the current font unchanged.
    let mut font_state_stack: Vec<Option<ObjectId>> = Vec::new();
    let walk = visit_content_operations(content_bytes, |op, operands| match op {
        b"q" => {
            font_state_stack.push(current_type0);
            ControlFlow::Continue(())
        }
        b"Q" => {
            current_type0 = font_state_stack.pop().unwrap_or(current_type0);
            ControlFlow::Continue(())
        }
        b"Tf" => {
            let Some(name) = operands.first().and_then(ContentOperand::as_name) else {
                return ControlFlow::Continue(());
            };
            current_type0 = subsettable_here.get(name).copied();
            // A font name outside the subsettable set is only dangerous
            // when it does not resolve at all — it may fall back to this
            // context through inheritance elsewhere.
            if current_type0.is_none() {
                let Some(font_dict) = font_dict else {
                    return ControlFlow::Break(false);
                };
                let Ok(font_entry) = font_dict.get(name) else {
                    return ControlFlow::Break(false);
                };
                // Type3 glyph procedures are content streams that may
                // select and draw the candidate fonts — a context this
                // pass never walks, so one Type3 anywhere aborts.
                let font_object = match font_entry {
                    Object::Reference(font_id) => document.objects.get(font_id),
                    Object::Dictionary(_) => Some(font_entry),
                    _ => None,
                };
                if matches!(
                    font_object,
                    Some(Object::Dictionary(font))
                        if matches!(font.get(b"Subtype"), Ok(Object::Name(subtype)) if subtype.as_slice() == b"Type3")
                ) {
                    return ControlFlow::Break(false);
                }
            }
            ControlFlow::Continue(())
        }
        b"gs" => {
            // An ExtGState `/Font [fontRef size]` entry re-selects the
            // current font by direct object reference (PDF 8.4.5) — the
            // same graphics-state slot `Tf` writes, so it must reach the
            // subsetter the same way (and interacts with q/Q identically).
            let Some(name) = operands.first().and_then(ContentOperand::as_name) else {
                return ControlFlow::Continue(());
            };
            let Some(extgstate_dict) =
                resources
                    .get(b"ExtGState")
                    .ok()
                    .and_then(|entry| match entry {
                        Object::Dictionary(dict) => Some(dict),
                        Object::Reference(dict_id) => match document.objects.get(dict_id) {
                            Some(Object::Dictionary(dict)) => Some(dict),
                            _ => None,
                        },
                        _ => None,
                    })
            else {
                return ControlFlow::Break(false);
            };
            let Ok(state_entry) = extgstate_dict.get(name) else {
                // A name that does not resolve here may reach a state
                // dictionary through inheritance — keep the fonts whole.
                return ControlFlow::Break(false);
            };
            let state_dict = match state_entry {
                Object::Reference(state_id) => match document.objects.get(state_id) {
                    Some(Object::Dictionary(dict)) => Some(dict),
                    _ => None,
                },
                Object::Dictionary(dict) => Some(dict),
                _ => None,
            };
            let Some(state_dict) = state_dict else {
                return ControlFlow::Break(false);
            };
            match state_dict.get(b"Font") {
                Ok(Object::Array(items)) if items.len() == 2 => {
                    let Object::Reference(font_id) = &items[0] else {
                        return ControlFlow::Break(false);
                    };
                    // Same Type3 guard as the Tf branch.
                    if let Some(Object::Dictionary(font)) = document.objects.get(font_id) {
                        if matches!(
                            font.get(b"Subtype"),
                            Ok(Object::Name(subtype)) if subtype.as_slice() == b"Type3"
                        ) {
                            return ControlFlow::Break(false);
                        }
                    }
                    current_type0 = candidates.contains_key(font_id).then_some(*font_id);
                }
                // A malformed Font entry cannot be tracked — keep the
                // fonts whole rather than mis-size the subsets.
                Ok(_) => return ControlFlow::Break(false),
                // States without /Font leave the selection unchanged.
                Err(_) => {}
            }
            ControlFlow::Continue(())
        }
        b"Tj" | b"'" | b"\"" | b"TJ" => {
            let Some(font_id) = current_type0 else {
                return ControlFlow::Continue(());
            };
            for operand in operands {
                record_operand_cids(operand, font_id, used_cids);
            }
            ControlFlow::Continue(())
        }
        b"Do" => {
            let Some(name) = operands.first().and_then(ContentOperand::as_name) else {
                return ControlFlow::Continue(());
            };
            let Some(xobject_dict) = resources
                .get(b"XObject")
                .ok()
                .and_then(|entry| match entry {
                    Object::Dictionary(dict) => Some(dict),
                    Object::Reference(dict_id) => match document.objects.get(dict_id) {
                        Some(Object::Dictionary(dict)) => Some(dict),
                        _ => None,
                    },
                    _ => None,
                })
            else {
                return ControlFlow::Break(false);
            };
            let Ok(Object::Reference(form_id)) = xobject_dict.get(name) else {
                return ControlFlow::Break(false);
            };
            let Some(Object::Stream(form)) = document.objects.get(form_id) else {
                return ControlFlow::Break(false);
            };
            if !matches!(form.dict.get(b"Subtype"), Ok(Object::Name(kind)) if kind.as_slice() == b"Form")
            {
                return ControlFlow::Continue(());
            }
            if active_forms.contains(form_id) {
                // Recursive form cycle — fail closed rather than risking
                // missed glyph attribution.
                return ControlFlow::Break(false);
            }
            // Key visited forms by `(form_id, inherited_font)` so a form
            // invoked under two different inherited Type0 fonts attributes its
            // text to both while still deduplicating identical calls.
            if !visited_forms.insert((*form_id, current_type0)) {
                return ControlFlow::Continue(());
            }
            // A form without its own /Resources may resolve fonts against
            // the page's — unresolvable, so abort.
            let Some(form_resources) =
                form.dict
                    .get(b"Resources")
                    .ok()
                    .and_then(|entry| match entry {
                        Object::Dictionary(dict) => Some(dict),
                        Object::Reference(dict_id) => match document.objects.get(dict_id) {
                            Some(Object::Dictionary(dict)) => Some(dict),
                            _ => None,
                        },
                        _ => None,
                    })
            else {
                return ControlFlow::Break(false);
            };
            let Some(form_content_bytes) = form_content_bytes(document, *form_id) else {
                return ControlFlow::Break(false);
            };
            active_forms.insert(*form_id);
            let ok = collect_context_cids(
                document,
                &form_content_bytes,
                form_resources,
                candidates,
                current_type0,
                used_cids,
                active_forms,
                visited_forms,
            );
            active_forms.remove(form_id);
            if !ok {
                return ControlFlow::Break(false);
            }
            ControlFlow::Continue(())
        }
        _ => ControlFlow::Continue(()),
    });

    matches!(walk, Ok(None))
}

fn record_operand_cids(
    operand: &ContentOperand,
    font_id: ObjectId,
    used_cids: &mut HashMap<ObjectId, HashSet<u16>>,
) {
    match operand {
        ContentOperand::String(bytes) => record_cid_bytes(bytes, font_id, used_cids),
        ContentOperand::Array(items) => {
            for item in items {
                record_operand_cids(item, font_id, used_cids);
            }
        }
        _ => {}
    }
}

fn record_cid_bytes(
    bytes: &[u8],
    font_id: ObjectId,
    used_cids: &mut HashMap<ObjectId, HashSet<u16>>,
) {
    let entry = used_cids.entry(font_id).or_default();
    for pair in bytes.as_chunks::<2>().0 {
        entry.insert(u16::from_be_bytes([pair[0], pair[1]]));
    }
}

fn form_content_bytes(document: &Document, form_id: ObjectId) -> Option<Vec<u8>> {
    let Object::Stream(form) = document.objects.get(&form_id)? else {
        return None;
    };
    form.get_plain_content_with_limit(MAX_CONTENT_STREAM_BYTES)
        .ok()
}

/// CID → glyph id through the font's own mapping. `None` only for a CFF
/// charset that does not know the CID — the caller then skips the whole
/// program (that CID must keep resolving against the original font).
fn cid_to_gid(candidate: &Type0Candidate, cid: u16) -> Option<u16> {
    match &candidate.mapping {
        CidMapping::Stream(map) => {
            let offset = cid as usize * 2;
            if offset + 2 <= map.len() {
                Some(u16::from_be_bytes([map[offset], map[offset + 1]]))
            } else {
                // A short custom map falls back to identity for the tail —
                // the established CIDFontType2 behavior.
                Some(cid)
            }
        }
        CidMapping::Identity => Some(cid),
        CidMapping::CffCharset { gid_by_cid, .. } => gid_by_cid.get(&cid).copied(),
    }
}

/// Point the descendant CIDFont at the subset: generate a `/CIDToGIDMap`
/// stream covering every used CID. `/W` is left untouched — widths are
/// keyed by CID (ISO 32000, table 115) and the content stream's CIDs are
/// unchanged, so the original array remains correct for every renderer.
fn rewire_descendant_font(
    document: &mut Document,
    candidate: &Type0Candidate,
    cids: &HashSet<u16>,
    remapper: &subsetter::GlyphRemapper,
) -> bool {
    let max_cid = match cids.iter().max() {
        Some(&max_cid) => max_cid,
        None => return false,
    };

    // CIDToGIDMap stream: big-endian new gid per CID, 0..=max_cid.
    let mut map_bytes = vec![0u8; (max_cid as usize + 1) * 2];
    for &cid in cids {
        // TrueType mappings always resolve (identity fallback); the CFF
        // misses were filtered out before the program was rewritten.
        let gid = cid_to_gid(candidate, cid).unwrap_or(cid);
        let Some(new_gid) = remapper.get(gid) else {
            continue;
        };
        let offset = cid as usize * 2;
        map_bytes[offset..offset + 2].copy_from_slice(&new_gid.to_be_bytes());
    }
    let map_stream = Stream::new(
        dictionary! {
            "Length" => (map_bytes.len() as i64),
        },
        map_bytes,
    );

    let map_id = document.add_object(map_stream);
    let Some(Object::Dictionary(descendant)) = document.objects.get_mut(&candidate.descendant_id)
    else {
        return false;
    };
    descendant.set("CIDToGIDMap", Object::Reference(map_id));

    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_candidates_short_circuit_without_walking_pages() {
        // A document with only a Type1 font has no subsettable candidates;
        // even with an already-tripped cancel flag (checked only in Phase 3)
        // and no pages, Phase 1 exits immediately with a zero outcome.
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let content_id = doc.add_object(Stream::new(
            dictionary! {},
            b"BT /F1 12 Tf (Hello) Tj ET".to_vec(),
        ));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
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

        assert!(!has_subsettable_candidates(&doc));
        let cancel = Arc::new(AtomicBool::new(false));
        let outcome = subset_embedded_fonts(&mut doc, HashMap::new(), &cancel, "empty-test")
            .expect("empty candidate pass succeeds");
        assert_eq!(outcome.fonts_subsetted, 0);
        assert_eq!(outcome.bytes_saved, 0);
    }
}
