//! Writes a [`Content`] model into a Word template `.docx`, replacing the
//! template body while preserving section properties, headers/footers, styles,
//! numbering, theme, and package parts, and copying any [`Block::Keep`] blocks
//! with full package-aware relationship/media/style/note/namespace import and
//! collision-safe ID remapping.

use std::collections::{HashMap, HashSet};

use crate::content::{Block, Content};
use crate::view::{BlockId, Locator};
use crate::writer::compare_pkg::{PkgBridge, collect_root_ignorable, merge_root_ignorable};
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

/// Returns true for elements whose `w:id` attribute is a Word revision ID.
fn is_revision_id_elem(ns: Option<&str>, local: &str) -> bool {
    (ns == Some(W)
        && (matches!(
            local,
            "ins"
                | "del"
                | "moveFrom"
                | "moveTo"
                | "cellIns"
                | "cellDel"
                | "cellMerge"
                | "moveFromRangeStart"
                | "moveFromRangeEnd"
                | "moveToRangeStart"
                | "moveToRangeEnd"
        ) || local.ends_with("Change")
            || local.starts_with("customXml")))
        || (ns == Some(W14_NS) && matches!(local, "conflictIns" | "conflictDel"))
}

/// Document-wide ID state for kept blocks so bookmarks, content-control IDs,
/// paragraph IDs, drawing IDs, and revision IDs never collide with generated
/// content or with repeated `#keep` instances.
struct KeepIdState {
    used_bookmark_ids: HashSet<String>,
    used_bookmark_names: HashSet<String>,
    used_sdt_ids: HashSet<i32>,
    next_sdt_id: i32,
}

impl KeepIdState {
    fn collect(tree: &Tree) -> Result<Self, Error> {
        let mut used_bookmark_ids = HashSet::new();
        let mut used_bookmark_names = HashSet::new();
        let mut used_sdt_ids = HashSet::new();
        let mut max_sdt_id: i32 = 1;

        for n in tree.descendants(tree.root_element())? {
            let Some(name) = tree.name(n)? else { continue };
            if name.namespace != Some(W) {
                continue;
            }
            if name.local == "bookmarkStart" {
                if let Some(id) = tree.attribute(n, Some(W), "id")? {
                    used_bookmark_ids.insert(id.into_owned());
                }
                if let Some(bm) = tree.attribute(n, Some(W), "name")? {
                    used_bookmark_names.insert(bm.into_owned());
                }
            } else if name.local == "sdtPr"
                && let Some(id_el) = tree.child(n, Some(W), "id")?
                && let Some(val) = tree.attribute(id_el, Some(W), "val")?
                && let Ok(v) = val.trim().parse::<i32>()
            {
                used_sdt_ids.insert(v);
                if v > max_sdt_id {
                    max_sdt_id = v;
                }
            }
        }

        Ok(Self {
            used_bookmark_ids,
            used_bookmark_names,
            used_sdt_ids,
            next_sdt_id: max_sdt_id.saturating_add(1).max(1),
        })
    }

    fn alloc_bookmark_id(&mut self, old_id: &str, ids: &mut Ids) -> String {
        if !old_id.is_empty() && self.used_bookmark_ids.insert(old_id.to_string()) {
            return old_id.to_string();
        }
        loop {
            let fresh = ids.bookmark().to_string();
            if self.used_bookmark_ids.insert(fresh.clone()) {
                return fresh;
            }
        }
    }

    fn alloc_bookmark_name(&mut self, old_name: &str) -> String {
        if self.used_bookmark_names.insert(old_name.to_string()) {
            return old_name.to_string();
        }
        let mut k = 1u32;
        loop {
            let suffix = format!("_keep{k}");
            let max_prefix = 40usize.saturating_sub(suffix.len());
            let prefix: String = old_name.chars().take(max_prefix).collect();
            let cand = format!("{prefix}{suffix}");
            if self.used_bookmark_names.insert(cand.clone()) {
                return cand;
            }
            k += 1;
        }
    }

    fn alloc_sdt_id(&mut self, old_val: &str) -> String {
        if let Ok(v) = old_val.trim().parse::<i32>()
            && self.used_sdt_ids.insert(v)
        {
            if v >= self.next_sdt_id {
                self.next_sdt_id = v.saturating_add(1).max(1);
            }
            return old_val.to_string();
        }
        loop {
            let v = self.next_sdt_id;
            self.next_sdt_id = self.next_sdt_id.wrapping_add(1);
            if self.next_sdt_id <= 0 {
                self.next_sdt_id = 1;
            }
            if v > 0 && self.used_sdt_ids.insert(v) {
                return v.to_string();
            }
        }
    }
}

/// Per-kept-block instance state for pairing `bookmarkStart`/`bookmarkEnd` and
/// remapping internal `REF`/`PAGEREF`/`HYPERLINK` targets when a bookmark name
/// had to be disambiguated.
#[derive(Default)]
struct InstanceState {
    active_bookmarks: HashMap<String, String>,
    renamed_bookmarks: HashMap<String, String>,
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
        let mut ids = Ids::collect(template, std::slice::from_ref(&tpl_main), seed)?;
        let mut pkg = PkgBridge::new(src, template, &src_main, &tpl_main, &mut ids)?;

        let mut imported_nodes: Vec<NodeId> = Vec::with_capacity(sentinel_nodes.len());
        {
            let src_tree = src.xml(&src_main)?;
            let tpl_tree = template.xml(&tpl_main)?;
            let src_ignorable: HashMap<String, String> = collect_root_ignorable(src_tree)?
                .into_iter()
                .map(|(p, u)| (u, p))
                .collect();
            let mut keep_state = KeepIdState::collect(tpl_tree)?;
            let mut needed_ignorable: Vec<(String, String)> = Vec::new();

            for (&src_node, &sentinel) in keep_nodes.iter().zip(sentinel_nodes.iter()) {
                let mut inst = InstanceState::default();
                let Some(imported) = import_kept_node(
                    src_tree,
                    tpl_tree,
                    src_node,
                    None,
                    &mut pkg,
                    &mut ids,
                    &mut keep_state,
                    &mut inst,
                    &src_ignorable,
                    &mut needed_ignorable,
                )?
                else {
                    return Err(Error::Invalid("failed to import kept block".into()));
                };
                if !inst.renamed_bookmarks.is_empty() {
                    remap_bookmark_refs(tpl_tree, imported, &inst.renamed_bookmarks)?;
                }
                tpl_tree.insert_before(sentinel, imported)?;
                tpl_tree.detach(sentinel)?;
                imported_nodes.push(imported);
            }

            if !needed_ignorable.is_empty() {
                merge_root_ignorable(tpl_tree, &needed_ignorable)?;
            }
        }
        pkg.apply_pending(src, template, &tpl_main)?;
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
    pkg: &mut PkgBridge,
    ids: &mut Ids,
    keep_state: &mut KeepIdState,
    inst: &mut InstanceState,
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
                    let old_id = src_tree
                        .attribute(src, Some(W), "id")?
                        .map(|v| v.into_owned())
                        .unwrap_or_default();
                    let Some(mapped_id) = inst.active_bookmarks.remove(&old_id) else {
                        return Ok(None);
                    };
                    let dst = dst_tree.create_element(Some(W), "w:bookmarkEnd")?;
                    dst_tree.set_attribute(dst, Some(W), "w:id", &mapped_id)?;
                    return Ok(Some(dst));
                }
                if name.local == "bookmarkStart" {
                    let old_id = src_tree
                        .attribute(src, Some(W), "id")?
                        .map(|v| v.into_owned())
                        .unwrap_or_default();
                    let old_name = src_tree
                        .attribute(src, Some(W), "name")?
                        .map(|v| v.into_owned());
                    let new_id = keep_state.alloc_bookmark_id(&old_id, ids);
                    inst.active_bookmarks.insert(old_id, new_id.clone());
                    let new_name = old_name.as_deref().map(|n| {
                        let mapped = keep_state.alloc_bookmark_name(n);
                        if mapped != n {
                            inst.renamed_bookmarks.insert(n.to_string(), mapped.clone());
                        }
                        mapped
                    });
                    let dst = dst_tree.create_element(Some(W), "w:bookmarkStart")?;
                    dst_tree.set_attribute(dst, Some(W), "w:id", &new_id)?;
                    if let Some(nn) = new_name {
                        dst_tree.set_attribute(dst, Some(W), "w:name", &nn)?;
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
                                pkg,
                                ids,
                                keep_state,
                                inst,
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

                // Remap drawing IDs (`wp:docPr/@id`, `pic:cNvPr/@id`, etc.).
                if is_drawing_id_elem && attr.name.namespace.is_none() && attr.name.local == "id" {
                    let fresh = ids.drawing().to_string();
                    dst_tree.set_attribute(dst, attr.name.namespace, &aqname, &fresh)?;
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
                    pkg,
                    ids,
                    keep_state,
                    inst,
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

/// Remaps internal bookmark targets (`w:hyperlink/@w:anchor`, `w:fldSimple/@w:instr`,
/// and `w:instrText`) inside an imported kept subtree when bookmarks in that
/// subtree were renamed to avoid collisions.
fn remap_bookmark_refs(
    tree: &mut Tree,
    root: NodeId,
    renamed: &HashMap<String, String>,
) -> Result<(), Error> {
    let nodes: Vec<NodeId> = std::iter::once(root)
        .chain(tree.descendants(root)?)
        .collect();
    for n in nodes {
        let Some(name) = tree.name(n)? else { continue };
        if name.namespace != Some(W) {
            continue;
        }
        match name.local {
            "hyperlink" => {
                if let Some(anchor) = tree
                    .attribute(n, Some(W), "anchor")?
                    .map(|v| v.into_owned())
                    && let Some(new_name) = renamed.get(&anchor)
                {
                    tree.set_attribute(n, Some(W), "w:anchor", new_name)?;
                }
            }
            "fldSimple" => {
                if let Some(instr) = tree.attribute(n, Some(W), "instr")?.map(|v| v.into_owned())
                    && let Some(updated) = rewrite_field_instr(&instr, renamed)
                {
                    tree.set_attribute(n, Some(W), "w:instr", &updated)?;
                }
            }
            "instrText" => {
                let kids: Vec<NodeId> = tree.children(n)?.collect();
                for k in kids {
                    if tree.kind(k)? == NodeKind::Text
                        && let Some(txt) = tree.text(k)?.map(|v| v.into_owned())
                        && let Some(updated) = rewrite_field_instr(&txt, renamed)
                    {
                        tree.set_text(k, &updated)?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn rewrite_field_instr(instr: &str, renamed: &HashMap<String, String>) -> Option<String> {
    let mut out = instr.to_string();
    let mut changed = false;
    for (old, new) in renamed {
        // Replace whole-token occurrences of `old` (bounded by whitespace, quotes, or edges).
        let bytes = out.as_bytes();
        let old_bytes = old.as_bytes();
        if old_bytes.is_empty() {
            continue;
        }
        let mut res = String::with_capacity(out.len());
        let mut i = 0usize;
        let mut matched_any = false;
        while i < bytes.len() {
            if bytes[i..].starts_with(old_bytes) {
                let before_ok =
                    i == 0 || matches!(bytes[i - 1], b' ' | b'\t' | b'"' | b'\'' | b'\r' | b'\n');
                let after = i + old_bytes.len();
                let after_ok = after == bytes.len()
                    || matches!(bytes[after], b' ' | b'\t' | b'"' | b'\'' | b'\r' | b'\n');
                if before_ok && after_ok {
                    res.push_str(new);
                    i = after;
                    matched_any = true;
                    continue;
                }
            }
            let ch = out[i..].chars().next().unwrap();
            res.push(ch);
            i += ch.len_utf8();
        }
        if matched_any {
            out = res;
            changed = true;
        }
    }
    changed.then_some(out)
}

fn attr_qname(name: &crate::xml::Name<'_>) -> String {
    if name.prefix.is_empty() {
        name.local.to_string()
    } else {
        format!("{}:{}", name.prefix, name.local)
    }
}
