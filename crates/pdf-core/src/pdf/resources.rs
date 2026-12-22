//! Unused-resource cleanup — remove `/Resources` entries (fonts, XObjects)
//! that no content stream in the owning tree actually references.
//! 未引用资源清理 — 删除内容流树中从未引用的 `/Resources` 条目（字体、XObject）。
//!
//! Mirrors `mutool clean -ggg`-style dead-weight removal, but every step is
//! deliberately fail-closed: the moment a page shows any pattern we cannot
//! prove safe (annotations with appearance streams, tiling patterns, Type3
//! fonts, a name that does not resolve in the immediate resource dictionary,
//! undecodable content), that page keeps all of its resources. Removed
//! entries orphan their target objects, which the save-time `prune_objects`
//! pass then drops.
//! 对标 `mutool clean -ggg` 式的冗余清理，但每一步都保守失败：只要页面出现
//! 无法证明安全的模式（带外观流的注解、平铺图案、Type3 字体、无法在当前
//! 资源字典解析的名字、无法解码的内容），该页面就原样保留全部资源。
//! 被删除条目的目标对象成为孤儿，由保存时的 `prune_objects` 兜底清除。

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;

use lopdf::{Dictionary, Document, Object, ObjectId};

use super::content::{page_content_bytes_strict, visit_content_operations, ContentOperand};

/// Total decompressed page-content bytes retained across the document for reuse
/// by the subsequent font-subsetting pass. Bounds cross-page cache memory on
/// very large documents; pages past this cap simply decompress on demand.
const MAX_CACHED_PAGE_CONTENT_BYTES: usize = 32 << 20;

/// Identifies which object's `/Resources` dictionary a usage set belongs to.
/// Pages with an inline (direct) resources dictionary own their entry; pages
/// sharing one indirect resources object are grouped under that object; a
/// page-tree node's inline dictionary is the owner for every page that
/// inherits it (spec 7.7.2 — `/Resources` is inheritable).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ResourcesOwner {
    Page(ObjectId),
    PageTree(ObjectId),
    SharedResources(ObjectId),
    Form(ObjectId),
}

/// Where a page's `/Resources` actually lives after inheritance.
#[derive(Debug, Clone, Copy)]
enum PageResources {
    /// An indirect resources object — every referencing page shares it.
    Shared(ObjectId),
    /// A dictionary carried inline by `holder`: the page itself, or the
    /// ancestor page-tree node an inherited entry was found on.
    Inline { holder: ObjectId },
}

/// Resolve the `/Resources` a page's names resolve against, climbing `/Parent`
/// for inherited entries (mirrors `fonts::effective_page_resources`). Pages
/// whose chain resolves to nothing are not resource users at all.
fn resolve_page_resources(document: &Document, page_id: ObjectId) -> Option<PageResources> {
    let mut current = page_id;
    let mut hops = 0;
    loop {
        let Object::Dictionary(page_dict) = document.objects.get(&current)? else {
            return None;
        };
        match page_dict.get(b"Resources") {
            Ok(Object::Reference(resources_id)) => {
                return Some(PageResources::Shared(*resources_id));
            }
            Ok(Object::Dictionary(_)) => {
                return Some(PageResources::Inline { holder: current });
            }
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

/// Names referenced by `Tf` / `Do` operators within one resource context.
#[derive(Default, Clone)]
struct UsedNames {
    fonts: HashSet<Vec<u8>>,
    xobjects: HashSet<Vec<u8>>,
}

/// Document-level memoization entry for one Form XObject: `None` means the
/// form (or a nested form it calls) failed a safety check or could not be
/// decoded; `Some(usage)` holds the union of all resource usages for the form
/// and every nested form it reaches.
type FormMemoCache = HashMap<ObjectId, Option<HashMap<ResourcesOwner, UsedNames>>>;

/// Remove unused `/Font` and `/XObject` entries and optionally return the
/// decompressed page content bytes so a following font-subsetting pass can
/// reuse them without decompressing every page a second time.
pub(crate) fn remove_unused_resources_with_content_cache(
    document: &mut Document,
    capture_page_contents: bool,
) -> (usize, HashMap<ObjectId, Vec<u8>>) {
    let pages = document.get_pages();

    // owner → union of used names across every page mapping to that owner.
    let mut usage_by_owner: HashMap<ResourcesOwner, UsedNames> = HashMap::new();
    // Which owners are safe to clean, and how to reach their dictionary.
    let mut cleanable: Vec<ResourcesOwner> = Vec::new();
    // Pages that passed every probe and completed their content walk.
    let mut processed_pages: HashSet<ObjectId> = HashSet::new();
    // Document-level Form XObject memoization: shared headers/watermarks decode
    // and walk at most once across the entire document.
    let mut form_cache: FormMemoCache = HashMap::new();
    let mut captured_contents: HashMap<ObjectId, Vec<u8>> = if capture_page_contents {
        HashMap::with_capacity(pages.len())
    } else {
        HashMap::new()
    };
    let mut cached_content_bytes: usize = 0;

    // Pages sharing one resources owner stand or fall together: a sibling
    // whose usage cannot be proven (failed safety probe, undecodable
    // content, …) must veto cleaning for the whole group — its untracked
    // references resolve against the same dictionary. Owners keyed by the
    // resolved location, so inherited resources count every inheriting page.
    let mut pages_by_owner: HashMap<ResourcesOwner, Vec<ObjectId>> = HashMap::new();

    // Resources owners that a not-provably-safe page reached — directly or
    // through forms — must keep everything.
    let mut blocked_owners: HashSet<ResourcesOwner> = HashSet::new();

    for page_id in pages.values().copied() {
        let Some(Object::Dictionary(page_dict)) = document.objects.get(&page_id) else {
            continue;
        };

        // Inheritable `/Resources`: a page without its own entry resolves
        // against the nearest ancestor's (spec 7.7.2). Such a page is a full
        // user of that dictionary — its walk must run, and a failed walk must
        // veto cleaning exactly like a referencing sibling's.
        let (owner, resources_dict) = match resolve_page_resources(document, page_id) {
            Some(PageResources::Shared(resources_id)) => {
                match document.objects.get(&resources_id) {
                    Some(Object::Dictionary(dict)) => {
                        (ResourcesOwner::SharedResources(resources_id), dict)
                    }
                    _ => {
                        block_annotation_resources(document, page_dict, &mut blocked_owners);
                        continue;
                    }
                }
            }
            Some(PageResources::Inline { holder }) => {
                let Some(Object::Dictionary(holder_dict)) = document.objects.get(&holder) else {
                    continue;
                };
                let Ok(Object::Dictionary(dict)) = holder_dict.get(b"Resources") else {
                    continue;
                };
                (
                    if holder == page_id {
                        ResourcesOwner::Page(page_id)
                    } else {
                        ResourcesOwner::PageTree(holder)
                    },
                    dict,
                )
            }
            None => {
                block_annotation_resources(document, page_dict, &mut blocked_owners);
                continue;
            }
        };
        pages_by_owner.entry(owner).or_default().push(page_id);

        if !page_is_safe(document, page_dict, resources_dict) {
            blocked_owners.insert(owner);
            block_unwalked_page_resources(document, page_dict, resources_dict, &mut blocked_owners);
            continue;
        }

        // A page can only be cleaned when its whole content tree resolves.
        let mut page_usage = UsedNames::default();
        let mut active_forms: HashSet<ObjectId> = HashSet::new();
        let mut form_usage: HashMap<ResourcesOwner, UsedNames> = HashMap::new();
        let mut hit_cycle = false;
        let Some(content_bytes) =
            page_content_bytes_strict(document, page_id, super::MAX_CONTENT_STREAM_BYTES)
        else {
            blocked_owners.insert(owner);
            block_unwalked_page_resources(document, page_dict, resources_dict, &mut blocked_owners);
            continue;
        };

        let walked = collect_used_names(
            document,
            &content_bytes,
            resources_dict,
            &mut page_usage,
            &mut WalkState {
                active_forms: &mut active_forms,
                form_usage: &mut form_usage,
                form_cache: &mut form_cache,
                hit_cycle: &mut hit_cycle,
            },
        );
        if capture_page_contents
            && cached_content_bytes.saturating_add(content_bytes.len())
                <= MAX_CACHED_PAGE_CONTENT_BYTES
        {
            cached_content_bytes += content_bytes.len();
            captured_contents.insert(page_id, content_bytes);
        }
        if !walked {
            blocked_owners.insert(owner);
            block_unwalked_page_resources(document, page_dict, resources_dict, &mut blocked_owners);
            continue;
        }

        // Merge the page and every successfully walked form into their
        // actual resource-dictionary owners — two forms sharing one
        // /Resources object must union their names there, not clean it in
        // isolation twice (which would delete each other's entries).
        merge_usage(&mut usage_by_owner, owner, &page_usage);
        for (form_owner, usage) in form_usage {
            merge_usage(&mut usage_by_owner, form_owner, &usage);
            cleanable.push(form_owner);
        }
        processed_pages.insert(page_id);
        cleanable.push(owner);
    }

    // Cleanable owners may repeat (several pages sharing one resources
    // object, or one form walked from several pages) — dedupe before the
    // mutable pass, and only clean owners every visitor proved safe.
    cleanable.sort_unstable_by_key(|owner| match owner {
        ResourcesOwner::Page(id)
        | ResourcesOwner::PageTree(id)
        | ResourcesOwner::SharedResources(id)
        | ResourcesOwner::Form(id) => *id,
    });
    cleanable.dedup();
    // A page-resource owner is cleaned only when every page using it —
    // referencing or inheriting — was fully processed; one unproven page (or
    // a form only that page reaches) vetoes the group. Form owners entered
    // `cleanable` only through a completed walk of their own content, and an
    // inline dictionary nothing walked is never cleaned in the first place.
    cleanable.retain(|owner| {
        if blocked_owners.contains(owner) {
            return false;
        }
        match owner {
            ResourcesOwner::Form(_) => true,
            _ => pages_by_owner
                .get(owner)
                .is_some_and(|ids| ids.iter().all(|id| processed_pages.contains(id))),
        }
    });

    let mut removed_entries = 0;
    for owner in cleanable {
        let Some(usage) = usage_by_owner.get(&owner) else {
            continue;
        };
        removed_entries += clean_owner_resources(document, owner, usage);
    }

    (removed_entries, captured_contents)
}

fn merge_usage(
    target: &mut HashMap<ResourcesOwner, UsedNames>,
    owner: ResourcesOwner,
    usage: &UsedNames,
) {
    let entry = target.entry(owner).or_default();
    entry.fonts.extend(usage.fonts.iter().cloned());
    entry.xobjects.extend(usage.xobjects.iter().cloned());
}

/// Block all shared resources objects reachable from an unwalked page —
/// through its form XObjects, tiling patterns, ExtGState soft-mask groups,
/// and annotation appearance streams.
fn block_unwalked_page_resources(
    document: &Document,
    page_dict: &Dictionary,
    resources_dict: &Dictionary,
    blocked: &mut HashSet<ResourcesOwner>,
) {
    let mut visited: HashSet<ObjectId> = HashSet::new();
    block_resources_tree(document, resources_dict, blocked, &mut visited);
    block_annotation_resources(document, page_dict, blocked);
}

fn block_annotation_resources(
    document: &Document,
    page_dict: &Dictionary,
    blocked: &mut HashSet<ResourcesOwner>,
) {
    let Ok(Some(annotations)) = resolve_page_annots(document, page_dict) else {
        return;
    };
    let mut visited: HashSet<ObjectId> = HashSet::new();
    for annotation in annotations {
        let Some(annot_dict) = dereference_dictionary(document, annotation) else {
            continue;
        };
        let Ok(ap_entry) = annot_dict.get(b"AP") else {
            continue;
        };
        let Some(ap_dict) = dereference_dictionary(document, ap_entry) else {
            continue;
        };
        for (_, sub_entry) in ap_dict.iter() {
            match sub_entry {
                Object::Reference(id) => {
                    if let Some(Object::Dictionary(sub_dict)) = document.objects.get(id) {
                        for (_, leaf) in sub_dict.iter() {
                            if let Object::Reference(form_id) = leaf {
                                block_content_stream_resources(
                                    document,
                                    *form_id,
                                    blocked,
                                    &mut visited,
                                );
                            }
                        }
                    } else {
                        block_content_stream_resources(document, *id, blocked, &mut visited);
                    }
                }
                Object::Dictionary(sub_dict) => {
                    for (_, leaf) in sub_dict.iter() {
                        if let Object::Reference(form_id) = leaf {
                            block_content_stream_resources(
                                document,
                                *form_id,
                                blocked,
                                &mut visited,
                            );
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

fn block_resources_tree(
    document: &Document,
    resources_dict: &Dictionary,
    blocked: &mut HashSet<ResourcesOwner>,
    visited: &mut HashSet<ObjectId>,
) {
    if let Some(xobject_dict) = resources_dict
        .get(b"XObject")
        .ok()
        .and_then(|entry| dereference_dictionary(document, entry))
    {
        for (_, entry) in xobject_dict.iter() {
            if let Object::Reference(form_id) = entry {
                block_content_stream_resources(document, *form_id, blocked, visited);
            }
        }
    }
    if let Some(pattern_dict) = resources_dict
        .get(b"Pattern")
        .ok()
        .and_then(|entry| dereference_dictionary(document, entry))
    {
        for (_, entry) in pattern_dict.iter() {
            if let Object::Reference(pattern_id) = entry {
                block_content_stream_resources(document, *pattern_id, blocked, visited);
            }
        }
    }
    if let Some(extgstate_dict) = resources_dict
        .get(b"ExtGState")
        .ok()
        .and_then(|entry| dereference_dictionary(document, entry))
    {
        for (_, entry) in extgstate_dict.iter() {
            let Some(state_dict) = dereference_dictionary(document, entry) else {
                continue;
            };
            let Some(smask_dict) = state_dict
                .get(b"SMask")
                .ok()
                .and_then(|smask| dereference_dictionary(document, smask))
            else {
                continue;
            };
            if let Ok(Object::Reference(group_id)) = smask_dict.get(b"G") {
                block_content_stream_resources(document, *group_id, blocked, visited);
            }
        }
    }
}

/// Block the shared resources of one content-carrying stream (Form XObject,
/// tiling Pattern, transparency-group SMask, or annotation appearance stream)
/// and everything it can reach.
fn block_content_stream_resources(
    document: &Document,
    stream_id: ObjectId,
    blocked: &mut HashSet<ResourcesOwner>,
    visited: &mut HashSet<ObjectId>,
) {
    if !visited.insert(stream_id) {
        return;
    }
    let Some(Object::Stream(stream)) = document.objects.get(&stream_id) else {
        return;
    };
    let Some(stream_resources) = stream
        .dict
        .get(b"Resources")
        .ok()
        .and_then(|entry| dereference_dictionary(document, entry))
    else {
        return;
    };
    if let Ok(Object::Reference(resources_id)) = stream.dict.get(b"Resources") {
        blocked.insert(ResourcesOwner::SharedResources(*resources_id));
    }
    block_resources_tree(document, stream_resources, blocked, visited);
}

/// Resolve a page's `/Annots` entry, handling both direct arrays and indirect
/// references to arrays (ISO 32000-1 Table 30). Returns `Err(())` when
/// `/Annots` is present with a non-null, non-array, or unresolvable target so
/// callers fail closed.
fn resolve_page_annots<'a>(
    document: &'a Document,
    page_dict: &'a Dictionary,
) -> Result<Option<&'a [Object]>, ()> {
    match page_dict.get(b"Annots") {
        Err(_) | Ok(Object::Null) => Ok(None),
        Ok(Object::Array(annotations)) => Ok(Some(annotations.as_slice())),
        Ok(Object::Reference(annots_id)) => match document.objects.get(annots_id) {
            Some(Object::Array(annotations)) => Ok(Some(annotations.as_slice())),
            Some(Object::Null) => Ok(None),
            _ => Err(()),
        },
        Ok(_) => Err(()),
    }
}

/// Shared fail-closed annotation probe used by both resource cleanup and font
/// subsetting: returns `true` if the page carries any annotation with an `/AP`
/// appearance stream, or if `/Annots` / an annotation entry cannot be resolved.
pub(super) fn page_has_unsafe_annotations(document: &Document, page_dict: &Dictionary) -> bool {
    let Ok(maybe_annotations) = resolve_page_annots(document, page_dict) else {
        return true;
    };
    let Some(annotations) = maybe_annotations else {
        return false;
    };
    annotations.iter().any(|annotation| {
        let Some(annotation_dict) = dereference_dictionary(document, annotation) else {
            return true;
        };
        matches!(annotation_dict.get(b"AP"), Ok(ap) if !matches!(ap, Object::Null))
    })
}

/// Shared fail-closed resource probe for unwalked content-carrying resources:
/// - `/Pattern` entries (tiling patterns are full content streams that may
///   reference fonts, XObjects, and draw glyphs)
/// - `/ExtGState` entries with `/SMask` (transparency group `/G` Form XObjects
///   that may reference fonts, XObjects, and draw glyphs)
///
/// Also fails closed if `/Pattern` or `/ExtGState` (or any entry inside) is
/// present but cannot be resolved to a dictionary.
pub(super) fn resources_have_unwalked_content(
    document: &Document,
    resources_dict: &Dictionary,
) -> bool {
    if let Ok(pattern_entry) = resources_dict.get(b"Pattern") {
        if !matches!(pattern_entry, Object::Null) {
            let Some(pattern_dict) = dereference_dictionary(document, pattern_entry) else {
                return true;
            };
            if !pattern_dict.is_empty() {
                return true;
            }
        }
    }

    if let Ok(extgstate_entry) = resources_dict.get(b"ExtGState") {
        if !matches!(extgstate_entry, Object::Null) {
            let Some(extgstate_dict) = dereference_dictionary(document, extgstate_entry) else {
                return true;
            };
            for (_, entry) in extgstate_dict.iter() {
                let Some(state_dict) = dereference_dictionary(document, entry) else {
                    return true;
                };
                if let Ok(smask_entry) = state_dict.get(b"SMask") {
                    let resolved = dereference(document, smask_entry);
                    let is_none_or_null = match resolved {
                        Some(Object::Null) => true,
                        Some(Object::Name(name)) => name.as_slice() == b"None",
                        _ => false,
                    };
                    if !is_none_or_null {
                        return true;
                    }
                }
            }
        }
    }

    false
}

/// Whole-page safety probes for patterns whose resource usage cannot be
/// derived from the page content tree alone. `resources_dict` is the
/// page's effective (possibly inherited) resources dictionary.
fn page_is_safe(document: &Document, page_dict: &Dictionary, resources_dict: &Dictionary) -> bool {
    if page_has_unsafe_annotations(document, page_dict) {
        return false;
    }

    resources_prove_safe(document, resources_dict)
}

/// Probes shared by the page gate and the form walk: usage patterns the
/// `Tf`/`Do` interpretation below cannot see (`/Pattern`, `ExtGState /SMask`,
/// `ExtGState /Font`).
fn resources_prove_safe(document: &Document, resources_dict: &Dictionary) -> bool {
    if resources_have_unwalked_content(document, resources_dict) {
        return false;
    }

    // ExtGState `/Font` entries select fonts by direct object reference
    // (PDF 8.4.5) — a font used only through `gs` never appears as a `Tf`
    // operand, so its resource entry must not be judged unused. Out of
    // scope, opt out.
    if let Some(extgstate_dict) = resources_dict
        .get(b"ExtGState")
        .ok()
        .and_then(|entry| dereference_dictionary(document, entry))
    {
        for (_, entry) in extgstate_dict.iter() {
            let Some(state_dict) = dereference_dictionary(document, entry) else {
                return false;
            };
            if matches!(state_dict.get(b"Font"), Ok(v) if !matches!(v, Object::Null)) {
                return false;
            }
        }
    }

    true
}

fn dereference<'a>(document: &'a Document, object: &'a Object) -> Option<&'a Object> {
    match object {
        Object::Reference(object_id) => document.objects.get(object_id),
        _ => Some(object),
    }
}

fn dereference_dictionary<'a>(
    document: &'a Document,
    object: &'a Object,
) -> Option<&'a Dictionary> {
    match dereference(document, object)? {
        Object::Dictionary(dict) => Some(dict),
        _ => None,
    }
}

struct WalkState<'a> {
    active_forms: &'a mut HashSet<ObjectId>,
    form_usage: &'a mut HashMap<ResourcesOwner, UsedNames>,
    form_cache: &'a mut FormMemoCache,
    hit_cycle: &'a mut bool,
}

/// Walk one decompressed content stream, recording the names it uses against
/// `usage`. `Do` recursion into form XObjects records against the form's
/// actual resource-dictionary owner — the shared object when the form's
/// `/Resources` is a reference (so sibling forms union there), the form
/// itself when the dict is inline. Form results are memoized document-wide
/// in `state.form_cache` so shared headers/watermarks decode only once.
/// Returns false when anything is off (including syntax errors, budget
/// limits, or unsupported inline images) — the caller then keeps this tree
/// untouched.
fn collect_used_names(
    document: &Document,
    content_bytes: &[u8],
    resources_dict: &Dictionary,
    usage: &mut UsedNames,
    state: &mut WalkState<'_>,
) -> bool {
    let font_dict = resources_dict
        .get(b"Font")
        .ok()
        .and_then(|entry| dereference_dictionary(document, entry));
    let xobject_dict = resources_dict
        .get(b"XObject")
        .ok()
        .and_then(|entry| dereference_dictionary(document, entry));

    // The same ExtGState/tiling-pattern probes as the page gate: a form's
    // resources may carry them just as well.
    if !resources_prove_safe(document, resources_dict) {
        return false;
    }

    let walk = visit_content_operations(content_bytes, |op, operands| match op {
        b"Tf" => {
            let Some(name) = operands.first().and_then(ContentOperand::as_name) else {
                return ControlFlow::Continue(());
            };
            let Some(font_dict) = font_dict else {
                return ControlFlow::Break(false);
            };
            let Ok(font_entry) = font_dict.get(name) else {
                // A font name that does not resolve here may rely on an
                // inheritance fallback — keep everything.
                return ControlFlow::Break(false);
            };
            // Type3 glyph procedures are content streams that may use the
            // page's resources — out of scope, opt out.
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
            usage.fonts.insert(name.to_vec());
            ControlFlow::Continue(())
        }
        b"Do" => {
            let Some(name) = operands.first().and_then(ContentOperand::as_name) else {
                return ControlFlow::Continue(());
            };
            let Some(xobject_dict) = xobject_dict else {
                return ControlFlow::Break(false);
            };
            let Ok(xobject_entry) = xobject_dict.get(name) else {
                return ControlFlow::Break(false);
            };
            usage.xobjects.insert(name.to_vec());

            // Recurse into form XObjects — they carry their own resource
            // context. Anything else (images, PostScript) is terminal.
            let Object::Reference(form_id) = xobject_entry else {
                return ControlFlow::Continue(());
            };
            if state.active_forms.contains(form_id) {
                *state.hit_cycle = true;
                return ControlFlow::Continue(());
            }
            if let Some(cached) = state.form_cache.get(form_id) {
                match cached {
                    Some(subtree) => {
                        for (owner, used) in subtree {
                            merge_usage(state.form_usage, *owner, used);
                        }
                        return ControlFlow::Continue(());
                    }
                    None => return ControlFlow::Break(false),
                }
            }
            let Some(Object::Stream(form)) = document.objects.get(form_id) else {
                return ControlFlow::Break(false);
            };
            if !matches!(form.dict.get(b"Subtype"), Ok(Object::Name(subtype)) if subtype.as_slice() == b"Form")
            {
                return ControlFlow::Continue(());
            }
            // A form without its own /Resources may fall back to the
            // page's — its content decides nothing here.
            let Some(form_resources) = form
                .dict
                .get(b"Resources")
                .ok()
                .and_then(|entry| dereference_dictionary(document, entry))
            else {
                state.form_cache.insert(*form_id, None);
                return ControlFlow::Break(false);
            };
            let Some(form_content_bytes) = form_content_bytes(document, *form_id) else {
                state.form_cache.insert(*form_id, None);
                return ControlFlow::Break(false);
            };
            let mut nested = UsedNames::default();
            let mut subtree_usage: HashMap<ResourcesOwner, UsedNames> = HashMap::new();
            let mut subtree_hit_cycle = false;
            state.active_forms.insert(*form_id);
            let ok = collect_used_names(
                document,
                &form_content_bytes,
                form_resources,
                &mut nested,
                &mut WalkState {
                    active_forms: state.active_forms,
                    form_usage: &mut subtree_usage,
                    form_cache: state.form_cache,
                    hit_cycle: &mut subtree_hit_cycle,
                },
            );
            state.active_forms.remove(form_id);
            *state.hit_cycle |= subtree_hit_cycle;
            if !ok {
                if !subtree_hit_cycle {
                    state.form_cache.insert(*form_id, None);
                }
                return ControlFlow::Break(false);
            }
            // Attribution key: the dictionary this form's names resolve
            // against — the shared object when referenced (sibling forms
            // union into the same bucket), the form itself when inline.
            let form_owner = match form.dict.get(b"Resources") {
                Ok(Object::Reference(resources_id)) => {
                    ResourcesOwner::SharedResources(*resources_id)
                }
                _ => ResourcesOwner::Form(*form_id),
            };
            merge_usage(&mut subtree_usage, form_owner, &nested);
            for (owner, used) in &subtree_usage {
                merge_usage(state.form_usage, *owner, used);
            }
            if !subtree_hit_cycle {
                state.form_cache.insert(*form_id, Some(subtree_usage));
            }
            ControlFlow::Continue(())
        }
        _ => ControlFlow::Continue(()),
    });

    matches!(walk, Ok(None))
}

/// Decompress a form XObject's content stream within the content bomb limit.
fn form_content_bytes(document: &Document, form_id: ObjectId) -> Option<Vec<u8>> {
    let Object::Stream(form) = document.objects.get(&form_id)? else {
        return None;
    };
    form.get_plain_content_with_limit(super::MAX_CONTENT_STREAM_BYTES)
        .ok()
}

/// Remove unused `/Font` and `/XObject` entries from one owner's resources.
fn clean_owner_resources(
    document: &mut Document,
    owner: ResourcesOwner,
    usage: &UsedNames,
) -> usize {
    // Where the owner's dictionary lives: an indirect resources object, or
    // an inline entry carried by a holder (the page itself, a page-tree
    // node for inherited resources, or a form XObject).
    enum DictionaryLocation {
        Shared(ObjectId),
        Inline(ObjectId),
    }

    let location = match owner {
        ResourcesOwner::Page(page_id) | ResourcesOwner::PageTree(page_id) => {
            let Some(Object::Dictionary(holder_dict)) = document.objects.get(&page_id) else {
                return 0;
            };
            match holder_dict.get(b"Resources") {
                Ok(Object::Reference(resources_id)) => DictionaryLocation::Shared(*resources_id),
                Ok(Object::Dictionary(_)) => DictionaryLocation::Inline(page_id),
                _ => return 0,
            }
        }
        ResourcesOwner::SharedResources(resources_id) => DictionaryLocation::Shared(resources_id),
        ResourcesOwner::Form(form_id) => {
            let Some(Object::Stream(form)) = document.objects.get(&form_id) else {
                return 0;
            };
            match form.dict.get(b"Resources") {
                Ok(Object::Reference(resources_id)) => DictionaryLocation::Shared(*resources_id),
                Ok(Object::Dictionary(_)) => DictionaryLocation::Inline(form_id),
                _ => return 0,
            }
        }
    };

    match location {
        DictionaryLocation::Shared(resources_id) => {
            let Some(Object::Dictionary(resources_dict)) = document.objects.get_mut(&resources_id)
            else {
                return 0;
            };
            clean_resource_dictionary(resources_dict, usage)
        }
        // Inline resources: mutate through the object carrying the entry.
        DictionaryLocation::Inline(holder_id) => match document.objects.get_mut(&holder_id) {
            Some(Object::Dictionary(holder_dict)) => {
                let Ok(Object::Dictionary(resources_dict)) = holder_dict.get_mut(b"Resources")
                else {
                    return 0;
                };
                clean_resource_dictionary(resources_dict, usage)
            }
            Some(Object::Stream(form)) => {
                let Ok(Object::Dictionary(resources_dict)) = form.dict.get_mut(b"Resources") else {
                    return 0;
                };
                clean_resource_dictionary(resources_dict, usage)
            }
            _ => 0,
        },
    }
}

fn clean_resource_dictionary(resources_dict: &mut Dictionary, usage: &UsedNames) -> usize {
    let mut removed = 0;

    for key in [b"Font".as_slice(), b"XObject".as_slice()] {
        let Ok(Object::Dictionary(category)) = resources_dict.get_mut(key) else {
            continue;
        };
        let unused: Vec<Vec<u8>> = category
            .iter()
            .filter(|(name, _)| {
                let used = match key {
                    b"Font" => usage.fonts.contains(name.as_slice()),
                    _ => usage.xobjects.contains(name.as_slice()),
                };
                !used
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in unused {
            if category.remove(&name).is_some() {
                removed += 1;
            }
        }
    }

    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Stream};

    #[test]
    fn shared_form_xobject_memoizes_and_cleans_unused_entries() {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let used_font = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let unused_font = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Courier",
        });
        let form_id = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 100.into(), 20.into()],
                "Resources" => dictionary! {
                    "Font" => dictionary! {
                        "F1" => used_font,
                        "FUnused" => unused_font,
                    },
                },
            },
            b"BT /F1 10 Tf (Header) Tj ET\n".to_vec(),
        ));

        let mut kids = Vec::new();
        for _ in 0..4 {
            let content_id = doc.add_object(Stream::new(dictionary! {}, b"/Fm0 Do\n".to_vec()));
            let page_id = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "Contents" => content_id,
                "Resources" => dictionary! {
                    "XObject" => dictionary! { "Fm0" => form_id },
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
                "Count" => 4,
            }),
        );
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);

        let (removed, captured) = remove_unused_resources_with_content_cache(&mut doc, true);
        assert_eq!(removed, 1, "unused font inside shared form must be removed");
        assert_eq!(captured.len(), 4, "all 4 page contents should be captured");

        let form_stream = doc.objects.get(&form_id).unwrap().as_stream().unwrap();
        let form_fonts = form_stream
            .dict
            .get(b"Resources")
            .unwrap()
            .as_dict()
            .unwrap()
            .get(b"Font")
            .unwrap()
            .as_dict()
            .unwrap();
        assert!(form_fonts.has(b"F1"));
        assert!(!form_fonts.has(b"FUnused"));
    }
}
