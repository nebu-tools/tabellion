//! Writes a [`Content`] model into a Word template `.docx`, replacing the
//! template body while preserving section properties, headers/footers, styles,
//! numbering, theme, and package parts, and copying any [`Block::Keep`] blocks
//! with full package-aware relationship/media/style/note/namespace import and
//! collision-safe ID remapping.

use std::collections::HashMap;

use crate::content::{Block, Content};
use crate::view::{BlockId, Locator};
use crate::writer::compare_pkg::{
    BookmarkRefRemapper, KeepIdState, PkgBridge, collect_root_ignorable, collect_story_parts,
    is_revision_id_elem, merge_root_ignorable,
};
use crate::writer::ids::Ids;
use crate::writer::{Inserted, Place, WriteOptions};
use crate::xml::{NodeId, NodeKind, Tree};
use crate::{Document, Error, ns};

const W: &str = ns::W;
const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const M_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";
const WP_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const MC_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const W14_NS: &str = "http://schemas.microsoft.com/office/word/2010/wordml";

/// Returns true for Microsoft Office extension namespaces (`w14`, `wp14`,
/// `w15`, `w16*`) that Word requires to be listed in `mc:Ignorable` on
/// `<w:document>`.
fn is_ignorable_office_ext_ns(ns: &str) -> bool {
    ns.starts_with("http://schemas.microsoft.com/office/word/2010/")
        || ns.starts_with("http://schemas.microsoft.com/office/word/2012/")
        || ns.starts_with("http://schemas.microsoft.com/office/word/2015/")
        || ns.starts_with("http://schemas.microsoft.com/office/word/2016/")
        || ns.starts_with("http://schemas.microsoft.com/office/word/2018/")
        || ns.starts_with("http://schemas.microsoft.com/office/word/2020/")
        || ns.starts_with("http://schemas.microsoft.com/office/word/2023/")
}

/// Pre-resolved bookmark pairing and remapping across all selected kept blocks
/// in output order. Supports bookmarks spanning multiple kept blocks, distinct
/// instance mappings for repeated selections, and clean handling of partially
/// selected ranges (unmatched ends are omitted; unclosed starts are closed
/// immediately after their kept block).
struct BookmarkPlan {
    start_allocs: HashMap<(usize, NodeId), (String, Option<String>)>,
    end_allocs: HashMap<(usize, NodeId), String>,
    unclosed_after_block: HashMap<usize, Vec<String>>,
    block_renamed: Vec<HashMap<String, String>>,
    has_any_renames: bool,
}

impl BookmarkPlan {
    fn build(
        src_tree: &Tree,
        keep_nodes: &[NodeId],
        keep_state: &mut KeepIdState,
        ids: &mut Ids,
    ) -> Result<Self, Error> {
        let mut start_allocs: HashMap<(usize, NodeId), (String, Option<String>)> = HashMap::new();
        let mut end_allocs: HashMap<(usize, NodeId), String> = HashMap::new();
        let mut unclosed_after_block: HashMap<usize, Vec<String>> = HashMap::new();

        // Source body order lets us distinguish forward references from
        // backward references when the same pair of source blocks is kept
        // multiple times.
        let mut src_order: HashMap<NodeId, usize> = HashMap::new();
        if let Some(body) = src_tree.child(src_tree.root_element(), Some(W), "body")? {
            for (pos, ch) in src_tree.children(body)?.enumerate() {
                src_order.insert(ch, pos);
            }
        }

        // Maps source bookmark id -> (opening keep_idx, allocated new_id).
        let mut open: HashMap<String, (usize, String)> = HashMap::new();
        // Maps original bookmark name -> Vec<(keep_idx, def_src_pos, mapped_name)>
        // across ALL selected kept blocks (including unchanged definitions so
        // repeated instances pick the exact instance they belong to).
        let mut defs: HashMap<String, Vec<(usize, usize, String)>> = HashMap::new();
        let mut has_any_renames = false;

        for (keep_idx, &root) in keep_nodes.iter().enumerate() {
            let def_pos = src_order.get(&root).copied().unwrap_or(keep_idx);
            let nodes: Vec<NodeId> = std::iter::once(root)
                .chain(src_tree.descendants(root)?)
                .collect();
            for n in nodes {
                let Some(name) = src_tree.name(n)? else {
                    continue;
                };
                if name.namespace != Some(W) {
                    continue;
                }
                if name.local == "bookmarkStart" {
                    let old_id = src_tree
                        .attribute(n, Some(W), "id")?
                        .map(|v| v.into_owned())
                        .unwrap_or_default();
                    let old_name = src_tree
                        .attribute(n, Some(W), "name")?
                        .map(|v| v.into_owned());
                    // If a previous start with the same source id was never closed
                    // before this new start, close that previous start after its block.
                    if let Some((prev_idx, prev_new_id)) = open.remove(&old_id) {
                        unclosed_after_block
                            .entry(prev_idx)
                            .or_default()
                            .push(prev_new_id);
                    }
                    let new_id = keep_state.alloc_bookmark_id(&old_id, ids);
                    let new_name = old_name.as_deref().map(|nm| {
                        let mapped = keep_state.alloc_bookmark_name(nm);
                        if mapped != nm {
                            has_any_renames = true;
                        }
                        defs.entry(nm.to_string()).or_default().push((
                            keep_idx,
                            def_pos,
                            mapped.clone(),
                        ));
                        mapped
                    });
                    open.insert(old_id, (keep_idx, new_id.clone()));
                    start_allocs.insert((keep_idx, n), (new_id, new_name));
                } else if name.local == "bookmarkEnd" {
                    let old_id = src_tree
                        .attribute(n, Some(W), "id")?
                        .map(|v| v.into_owned())
                        .unwrap_or_default();
                    if let Some((_, mapped_id)) = open.remove(&old_id) {
                        end_allocs.insert((keep_idx, n), mapped_id);
                    }
                }
            }
        }

        // Resolve per-block bookmark reference mappings across the complete
        // kept selection (supporting forward, backward, same-block, and
        // repeated-instance references).
        let mut block_renamed: Vec<HashMap<String, String>> = Vec::with_capacity(keep_nodes.len());
        for (keep_idx, &root) in keep_nodes.iter().enumerate() {
            let mut effective: HashMap<String, String> = HashMap::new();
            if has_any_renames {
                let ref_pos = src_order.get(&root).copied().unwrap_or(keep_idx);
                for (old_name, occs) in &defs {
                    let chosen = if let Some((_, _, mapped)) =
                        occs.iter().find(|(d_idx, _, _)| *d_idx == keep_idx)
                    {
                        mapped
                    } else if occs.len() == 1 {
                        &occs[0].2
                    } else {
                        let def_pos = occs[0].1;
                        if ref_pos < def_pos {
                            // Forward reference in the source: bind to the nearest
                            // following kept instance, else the nearest preceding one.
                            occs.iter()
                                .find(|(d_idx, _, _)| *d_idx >= keep_idx)
                                .or_else(|| occs.iter().rfind(|(d_idx, _, _)| *d_idx < keep_idx))
                                .map(|(_, _, m)| m)
                                .unwrap()
                        } else {
                            // Backward reference in the source: bind to the nearest
                            // preceding kept instance, else the nearest following one.
                            occs.iter()
                                .rfind(|(d_idx, _, _)| *d_idx <= keep_idx)
                                .or_else(|| occs.iter().find(|(d_idx, _, _)| *d_idx > keep_idx))
                                .map(|(_, _, m)| m)
                                .unwrap()
                        }
                    };
                    if chosen != old_name {
                        effective.insert(old_name.clone(), chosen.clone());
                    }
                }
            }
            block_renamed.push(effective);
        }

        // Any still-open bookmarkStart had its bookmarkEnd outside the kept
        // selection: close it immediately after its opening kept block so
        // every emitted bookmarkStart has a valid matching bookmarkEnd.
        for (_, (open_idx, new_id)) in open {
            unclosed_after_block
                .entry(open_idx)
                .or_default()
                .push(new_id);
        }

        Ok(Self {
            start_allocs,
            end_allocs,
            unclosed_after_block,
            block_renamed,
            has_any_renames,
        })
    }
}

/// Writes `content` into `template`, replacing its existing body blocks while
/// preserving `w:sectPr`, headers/footers, styles, numbering, and package parts.
///
/// Any [`Block::Keep`] blocks are copied from `source` (falling back to
/// `template`'s original body before clearing when `source` is `None`) with
/// full package-aware import of relationships, media, styles, numbering,
/// footnotes, endnotes, comments, bookmarks, content-control IDs, drawing IDs,
/// and required namespace/compatibility declarations.
pub fn write_to_document(
    template: &mut Document,
    source: Option<&mut Document>,
    content: &Content,
    opts: &WriteOptions,
) -> Result<Inserted, Error> {
    content.check(&opts.limits)?;

    // Collect all Keep block IDs and validate them before mutating `template`.
    let mut keep_ids: Vec<(usize, BlockId)> = Vec::new();
    for (idx, blk) in content.blocks.iter().enumerate() {
        if let Block::Keep { id } = blk {
            let bid: BlockId = id
                .parse()
                .map_err(|e| Error::Invalid(format!("blocks[{idx}].id: {e}")))?;
            keep_ids.push((idx, bid));
        }
    }

    // Snapshot `template` before clearing its body if we need to resolve keeps from it.
    let mut template_snapshot: Option<Document> = if !keep_ids.is_empty() && source.is_none() {
        let bytes = template.to_bytes()?;
        Some(Document::from_bytes(bytes)?)
    } else {
        None
    };

    let mut keep_src: Option<&mut Document> = match source {
        Some(s) => Some(s),
        None => template_snapshot.as_mut(),
    };

    // Pre-verify every requested `#keep` block exists in `keep_src`.
    let mut keep_nodes: Vec<NodeId> = Vec::with_capacity(keep_ids.len());
    if !keep_ids.is_empty() {
        let src = keep_src
            .as_mut()
            .expect("snapshot created when source is None");
        let views = src.views()?;
        for (idx, bid) in &keep_ids {
            let found = views.locate(&Locator::block(*bid)).map_err(|_| {
                Error::Invalid(format!(
                    "blocks[{idx}]: keep block {bid} not found in source document"
                ))
            })?;
            keep_nodes.push(found.node);
        }
    }

    // Clear `template`'s body, keeping only `w:sectPr`.
    let tpl_main = template.main_part().to_string();
    clear_body_preserving_sect_pr(template, &tpl_main)?;

    // Phase 1: insert all non-Keep chunks in order, placing an empty sentinel
    // `<w:p/>` at each Keep position so `template.insert` finishes all its own
    // relationship/style/ID allocations before `PkgBridge` inspects `template`.
    let mut aggregated = Inserted::default();
    let mut sentinel_nodes: Vec<NodeId> = Vec::with_capacity(keep_ids.len());

    let mut cursor = 0usize;
    let mut keep_iter = keep_ids.iter().peekable();
    while cursor < content.blocks.len() {
        if let Some(&&(k_idx, _)) = keep_iter.peek()
            && k_idx == cursor
        {
            keep_iter.next();
            let sentinel = append_sentinel_paragraph(template, &tpl_main)?;
            sentinel_nodes.push(sentinel);
            cursor += 1;
            continue;
        }
        let next_keep = keep_iter
            .peek()
            .map(|&&(k_idx, _)| k_idx)
            .unwrap_or(content.blocks.len());
        let chunk = &content.blocks[cursor..next_keep];
        let ins = template.insert(Place::End, chunk, opts)?;
        merge_inserted(&mut aggregated, ins);
        cursor = next_keep;
    }

    // Ensure non-empty body for Word / ECMA-376 validity when content has 0 blocks.
    if content.blocks.is_empty() {
        let _ = append_sentinel_paragraph(template, &tpl_main)?;
    }

    // Phase 2: replace each sentinel node with the package-imported Keep block.
    if !sentinel_nodes.is_empty() {
        let src = keep_src.expect("validated above");
        let src_main = src.main_part().to_string();

        let seed = seed_from_sha(&template.sha256());
        let story_parts = collect_story_parts(template, &tpl_main)?;
        let mut ids = Ids::collect(template, &story_parts, seed)?;
        let mut keep_state = KeepIdState::collect_parts(template, &story_parts)?;
        let mut pkg = PkgBridge::new(src, template, &src_main, &tpl_main, &mut ids)?;

        let mut imported_nodes: Vec<NodeId> = Vec::with_capacity(sentinel_nodes.len());
        {
            let src_tree = src.xml(&src_main)?;
            let tpl_tree = template.xml(&tpl_main)?;
            let src_ignorable: HashMap<String, String> = collect_root_ignorable(src_tree)?
                .into_iter()
                .map(|(p, u)| (u, p))
                .collect();
            let bm_plan = BookmarkPlan::build(src_tree, &keep_nodes, &mut keep_state, &mut ids)?;
            let mut needed_ignorable: Vec<(String, String)> = Vec::new();
            let mut remapper = BookmarkRefRemapper::new();
            let empty_renamed: HashMap<String, String> = HashMap::new();

            for (keep_idx, (&src_node, &sentinel)) in
                keep_nodes.iter().zip(sentinel_nodes.iter()).enumerate()
            {
                let Some(imported) = import_kept_node(
                    src_tree,
                    tpl_tree,
                    src_node,
                    None,
                    keep_idx,
                    &bm_plan,
                    &mut pkg,
                    &mut ids,
                    &mut keep_state,
                    &src_ignorable,
                    &mut needed_ignorable,
                )?
                else {
                    return Err(Error::Invalid("failed to import kept block".into()));
                };
                if bm_plan.has_any_renames {
                    let renamed = bm_plan
                        .block_renamed
                        .get(keep_idx)
                        .unwrap_or(&empty_renamed);
                    remapper.remap_subtree(tpl_tree, imported, renamed)?;
                }
                tpl_tree.insert_before(sentinel, imported)?;
                if let Some(unclosed) = bm_plan.unclosed_after_block.get(&keep_idx) {
                    for mapped_id in unclosed {
                        let end_el = tpl_tree.create_element(Some(W), "w:bookmarkEnd")?;
                        tpl_tree.set_attribute(end_el, Some(W), "w:id", mapped_id)?;
                        tpl_tree.insert_before(sentinel, end_el)?;
                    }
                }
                tpl_tree.detach(sentinel)?;
                imported_nodes.push(imported);
            }
            if bm_plan.has_any_renames {
                remapper.finish(tpl_tree)?;
            }

            if !needed_ignorable.is_empty() {
                merge_root_ignorable(tpl_tree, &needed_ignorable)?;
            }
        }
        pkg.apply_pending(src, template, &tpl_main, &mut ids, Some(&mut keep_state))?;
        aggregated.nodes.push(imported_nodes);
    }

    // Recompute all non-layout fields (`SEQ`, `REF`, etc.) so captions and
    // cross-references have accurate cached values without Word.
    let _ = template.update_fields()?;

    Ok(aggregated)
}

fn clear_body_preserving_sect_pr(doc: &mut Document, main: &str) -> Result<(), Error> {
    let tree = doc.xml(main)?;
    let Some(body) = tree.child(tree.root_element(), Some(W), "body")? else {
        return Err(Error::NotWord("the main part has no w:body".into()));
    };
    let children: Vec<NodeId> = tree.children(body)?.collect();
    for ch in children {
        let keep = tree
            .name(ch)?
            .is_some_and(|n| n.namespace == Some(W) && n.local == "sectPr");
        if !keep {
            tree.detach(ch)?;
        }
    }
    Ok(())
}

fn append_sentinel_paragraph(doc: &mut Document, main: &str) -> Result<NodeId, Error> {
    let tree = doc.xml(main)?;
    let Some(body) = tree.child(tree.root_element(), Some(W), "body")? else {
        return Err(Error::NotWord("the main part has no w:body".into()));
    };
    let p = tree.create_element(Some(W), "w:p")?;
    if let Some(sect_pr) = tree.child(body, Some(W), "sectPr")? {
        tree.insert_before(sect_pr, p)?;
    } else {
        tree.append(body, p)?;
    }
    Ok(p)
}

fn merge_inserted(dst: &mut Inserted, src: Inserted) {
    dst.nodes.extend(src.nodes);
    dst.roles.extend(src.roles);
    dst.styles_added.extend(src.styles_added);
    dst.table_styles.extend(src.table_styles);
    dst.labels.extend(src.labels);
    dst.renumbered += src.renumbered;
}

fn seed_from_sha(sha: &str) -> u64 {
    u64::from_str_radix(sha.get(..16).unwrap_or("0"), 16).unwrap_or(0)
}

/// Copies a kept block node from `src_tree` into `dst_tree`, preserving its
/// exact structure (including `w:sdtPr`, `w14:paraId`, `w14:textId`, text
/// boxes, etc.) while importing required namespaces and remapping colliding
/// package references and IDs.
#[allow(clippy::too_many_arguments)]
fn import_kept_node(
    src_tree: &Tree,
    dst_tree: &mut Tree,
    src: NodeId,
    parent_w_local: Option<&str>,
    keep_idx: usize,
    bm_plan: &BookmarkPlan,
    pkg: &mut PkgBridge,
    ids: &mut Ids,
    keep_state: &mut KeepIdState,
    src_ignorable: &HashMap<String, String>,
    needed_ignorable: &mut Vec<(String, String)>,
) -> Result<Option<NodeId>, Error> {
    match src_tree.kind(src)? {
        NodeKind::Text | NodeKind::CData => {
            let Some(txt) = src_tree.text(src)? else {
                return Ok(None);
            };
            Ok(Some(dst_tree.create_text(&txt)?))
        }
        NodeKind::Element => {
            let Some(name) = src_tree.name(src)? else {
                return Ok(None);
            };
            if name.namespace == Some(W) {
                if name.local == "bookmarkEnd" {
                    let Some(mapped_id) = bm_plan.end_allocs.get(&(keep_idx, src)) else {
                        return Ok(None);
                    };
                    let dst = dst_tree.create_element(Some(W), "w:bookmarkEnd")?;
                    dst_tree.set_attribute(dst, Some(W), "w:id", mapped_id)?;
                    return Ok(Some(dst));
                }
                if name.local == "bookmarkStart" {
                    let Some((new_id, new_name)) = bm_plan.start_allocs.get(&(keep_idx, src))
                    else {
                        return Ok(None);
                    };
                    let dst = dst_tree.create_element(Some(W), "w:bookmarkStart")?;
                    dst_tree.set_attribute(dst, Some(W), "w:id", new_id)?;
                    if let Some(nn) = new_name {
                        dst_tree.set_attribute(dst, Some(W), "w:name", nn)?;
                    }
                    for attr in src_tree.attributes(src)? {
                        if attr.name.namespace == Some(W)
                            && matches!(attr.name.local, "id" | "name")
                        {
                            continue;
                        }
                        if let Some(ans) = attr.name.namespace {
                            record_ignorable_if_needed(
                                ans,
                                attr.name.prefix,
                                src_ignorable,
                                needed_ignorable,
                            );
                        }
                        let aqname = attr_qname(&attr.name);
                        dst_tree.set_attribute(dst, attr.name.namespace, &aqname, &attr.value)?;
                    }
                    return Ok(Some(dst));
                }
            }

            // For `mc:AlternateContent`: ensure `mc:Choice/@Requires` prefixes
            // are declared on the destination `<w:document>` by importing their
            // namespace bindings from `src_tree`. Only fall back to `mc:Fallback`
            // if a required prefix has no binding in `src_tree` either.
            if name.namespace == Some(MC_NS) && name.local == "AlternateContent" {
                let dst_root = dst_tree.root_element();
                let mut choice_ok = true;
                for ch in src_tree.children(src)? {
                    if src_tree.is(ch, Some(MC_NS), "Choice")?
                        && let Some(req) = src_tree.attribute(ch, None, "Requires")?
                    {
                        for prefix in req.split_whitespace() {
                            if dst_tree.namespace_of_prefix(dst_root, prefix)?.is_none() {
                                if let Some(uri) = src_tree.namespace_of_prefix(ch, prefix)? {
                                    let _ = dst_tree.declare_namespace(dst_root, prefix, uri)?;
                                    record_ignorable_if_needed(
                                        uri,
                                        prefix,
                                        src_ignorable,
                                        needed_ignorable,
                                    );
                                } else {
                                    choice_ok = false;
                                    break;
                                }
                            }
                        }
                    }
                }
                if !choice_ok && let Some(fb) = src_tree.child(src, Some(MC_NS), "Fallback")? {
                    let fb_children: Vec<NodeId> = src_tree.children(fb)?.collect();
                    for ch in fb_children {
                        if src_tree.kind(ch)? == NodeKind::Element {
                            return import_kept_node(
                                src_tree,
                                dst_tree,
                                ch,
                                parent_w_local,
                                keep_idx,
                                bm_plan,
                                pkg,
                                ids,
                                keep_state,
                                src_ignorable,
                                needed_ignorable,
                            );
                        }
                    }
                }
            }

            if let Some(ens) = name.namespace {
                record_ignorable_if_needed(ens, name.prefix, src_ignorable, needed_ignorable);
            }

            let qname = if name.prefix.is_empty() {
                if name.namespace == Some(W) {
                    format!("w:{}", name.local)
                } else if name.namespace == Some(M_NS) {
                    format!("m:{}", name.local)
                } else {
                    name.local.to_string()
                }
            } else {
                format!("{}:{}", name.prefix, name.local)
            };

            let dst = dst_tree.create_element(name.namespace, &qname)?;

            let is_drawing_id_elem =
                (name.namespace == Some(WP_NS) && name.local == "docPr") || name.local == "cNvPr";
            let is_sdt_id_elem =
                name.namespace == Some(W) && name.local == "id" && parent_w_local == Some("sdtPr");
            let is_rev_elem = is_revision_id_elem(name.namespace, name.local);

            for attr in src_tree.attributes(src)? {
                if let Some(ans) = attr.name.namespace {
                    record_ignorable_if_needed(
                        ans,
                        attr.name.prefix,
                        src_ignorable,
                        needed_ignorable,
                    );
                }
                let aqname = attr_qname(&attr.name);

                // Preserve non-colliding `w14:paraId` verbatim; allocate a fresh
                // one only if it collides (e.g. repeated `#keep`).
                if attr.name.namespace == Some(W14_NS) && attr.name.local == "paraId" {
                    let final_val = match u32::from_str_radix(attr.value.trim(), 16) {
                        Ok(v) if ids.reserve_para(v) => attr.value.into_owned(),
                        _ => format!("{:08X}", ids.para()),
                    };
                    dst_tree.set_attribute(dst, attr.name.namespace, &aqname, &final_val)?;
                    continue;
                }

                // Remap `w:sdtPr/w:id/@w:val` on collision (e.g. repeated `#keep`).
                if is_sdt_id_elem && attr.name.namespace == Some(W) && attr.name.local == "val" {
                    let mapped = keep_state.alloc_sdt_id(&attr.value);
                    dst_tree.set_attribute(dst, attr.name.namespace, &aqname, &mapped)?;
                    continue;
                }

                // Remap relationship attributes (`r:id`, `r:embed`, `r:link`).
                if attr.name.namespace == Some(R_NS)
                    && matches!(attr.name.local, "id" | "embed" | "link")
                {
                    if let Some(mapped) = pkg.import_rel(&attr.value) {
                        dst_tree.set_attribute(dst, attr.name.namespace, &aqname, &mapped)?;
                    }
                    continue;
                }

                // Remap colliding drawing IDs (`wp:docPr/@id`, `pic:cNvPr/@id`, etc.).
                if is_drawing_id_elem && attr.name.namespace.is_none() && attr.name.local == "id" {
                    let final_val = match attr.value.trim().parse::<u64>() {
                        Ok(v) if ids.reserve_drawing(v) => attr.value.into_owned(),
                        _ => ids.drawing().to_string(),
                    };
                    dst_tree.set_attribute(dst, attr.name.namespace, &aqname, &final_val)?;
                    continue;
                }

                // Remap colliding revision IDs (`w:ins/@w:id`, `w:del/@w:id`, etc.).
                if is_rev_elem && attr.name.namespace == Some(W) && attr.name.local == "id" {
                    let final_val = match attr.value.trim().parse::<u64>() {
                        Ok(v) if ids.reserve_revision(v) => attr.value.into_owned(),
                        _ => ids.revision().to_string(),
                    };
                    dst_tree.set_attribute(dst, attr.name.namespace, &aqname, &final_val)?;
                    continue;
                }

                // Remap footnote, endnote, and comment IDs.
                if name.namespace == Some(W)
                    && attr.name.namespace == Some(W)
                    && attr.name.local == "id"
                {
                    if name.local == "footnoteReference" {
                        let mapped = pkg.map_footnote_id_unique(&attr.value);
                        dst_tree.set_attribute(dst, attr.name.namespace, &aqname, &mapped)?;
                        continue;
                    }
                    if name.local == "endnoteReference" {
                        let mapped = pkg.map_endnote_id_unique(&attr.value);
                        dst_tree.set_attribute(dst, attr.name.namespace, &aqname, &mapped)?;
                        continue;
                    }
                    if matches!(
                        name.local,
                        "commentRangeStart" | "commentRangeEnd" | "commentReference"
                    ) {
                        let mapped = pkg.map_comment_id(&attr.value);
                        dst_tree.set_attribute(dst, attr.name.namespace, &aqname, &mapped)?;
                        continue;
                    }
                }

                // Remap style and numbering IDs on collision / missing definition.
                if name.namespace == Some(W)
                    && attr.name.namespace == Some(W)
                    && attr.name.local == "val"
                {
                    if matches!(name.local, "pStyle" | "rStyle" | "tblStyle") {
                        let mapped = pkg.map_style_id(&attr.value);
                        dst_tree.set_attribute(dst, attr.name.namespace, &aqname, &mapped)?;
                        continue;
                    } else if name.local == "numId" {
                        let mapped = pkg.map_num_id(&attr.value);
                        dst_tree.set_attribute(dst, attr.name.namespace, &aqname, &mapped)?;
                        continue;
                    }
                }

                dst_tree.set_attribute(dst, attr.name.namespace, &aqname, &attr.value)?;
            }

            let next_parent = (name.namespace == Some(W)).then_some(name.local);
            let children: Vec<NodeId> = src_tree.children(src)?.collect();
            for ch in children {
                if let Some(child_dst) = import_kept_node(
                    src_tree,
                    dst_tree,
                    ch,
                    next_parent,
                    keep_idx,
                    bm_plan,
                    pkg,
                    ids,
                    keep_state,
                    src_ignorable,
                    needed_ignorable,
                )? {
                    dst_tree.append(dst, child_dst)?;
                }
            }

            Ok(Some(dst))
        }
        _ => Ok(None),
    }
}

fn record_ignorable_if_needed(
    ns_uri: &str,
    prefix: &str,
    src_ignorable: &HashMap<String, String>,
    needed: &mut Vec<(String, String)>,
) {
    let pref = if let Some(p) = src_ignorable.get(ns_uri) {
        p.as_str()
    } else if is_ignorable_office_ext_ns(ns_uri) && !prefix.is_empty() {
        prefix
    } else {
        return;
    };
    if !needed.iter().any(|(_, u)| u == ns_uri) {
        needed.push((pref.to_string(), ns_uri.to_string()));
    }
}

fn attr_qname(name: &crate::xml::Name<'_>) -> String {
    if name.prefix.is_empty() {
        name.local.to_string()
    } else {
        format!("{}:{}", name.prefix, name.local)
    }
}
