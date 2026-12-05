//! Writes a [`Content`] model into a Word template `.docx`, replacing the
//! template body while preserving section properties, headers/footers, styles,
//! numbering, theme, and package parts, and copying any [`Block::Keep`] blocks
//! byte-for-byte with full package-aware relationship/media/style/note import.

use crate::content::{Block, Content};
use crate::view::{BlockId, Locator};
use crate::writer::compare_pkg::PkgBridge;
use crate::writer::ids::Ids;
use crate::writer::{Inserted, Place, WriteOptions};
use crate::xml::{NodeId, NodeKind, Tree};
use crate::{Document, Error, ns};

const W: &str = ns::W;
const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const M_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";
const WP_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const MC_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";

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

/// Writes `content` into `template`, replacing its existing body blocks while
/// preserving `w:sectPr`, headers/footers, styles, numbering, and package parts.
///
/// Any [`Block::Keep`] blocks are copied from `source` (falling back to
/// `template`'s original body before clearing when `source` is `None`) with
/// full package-aware import of relationships, media, styles, numbering,
/// footnotes, endnotes, comments, bookmarks, and drawing IDs.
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
            let ignorable_ns = template_ignorable_namespaces(tpl_tree)?;
            for (&src_node, &sentinel) in keep_nodes.iter().zip(sentinel_nodes.iter()) {
                let Some(imported) = import_kept_node(
                    src_tree,
                    tpl_tree,
                    src_node,
                    &mut pkg,
                    &mut ids,
                    &ignorable_ns,
                )?
                else {
                    return Err(Error::Invalid("failed to import kept block".into()));
                };
                tpl_tree.insert_before(sentinel, imported)?;
                tpl_tree.detach(sentinel)?;
                imported_nodes.push(imported);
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

fn template_ignorable_namespaces(tree: &Tree) -> Result<std::collections::HashSet<String>, Error> {
    let mut set = std::collections::HashSet::new();
    let root = tree.root_element();
    let Some(ign) = tree.attribute(root, Some(MC_NS), "Ignorable")? else {
        return Ok(set);
    };
    for p in ign.split_whitespace() {
        if let Some(uri) = tree.namespace_of_prefix(root, p)? {
            set.insert(uri.to_string());
        }
    }
    Ok(set)
}

/// Copies a kept block node from `src_tree` into `dst_tree`, preserving its
/// exact structure (including `w:sdtPr`, `w14:paraId` when the template
/// declares `mc:Ignorable` for its namespace, text boxes, etc.) while
/// remapping package references (relationships, media, styles, numbering,
/// footnotes, endnotes, comments, bookmarks, and drawing IDs) via `PkgBridge`.
fn import_kept_node(
    src_tree: &Tree,
    dst_tree: &mut Tree,
    src: NodeId,
    pkg: &mut PkgBridge,
    ids: &mut Ids,
    ignorable_ns: &std::collections::HashSet<String>,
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
                    let Some(mapped_id) = pkg.map_bookmark_end(&old_id) else {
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
                    let (new_id, new_name) =
                        pkg.map_bookmark_start(&old_id, old_name.as_deref(), ids);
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
                        let aqname = attr_qname(&attr.name);
                        dst_tree.set_attribute(dst, attr.name.namespace, &aqname, &attr.value)?;
                    }
                    return Ok(Some(dst));
                }
            }

            // For `mc:AlternateContent`: if a `mc:Choice/@Requires` prefix is not
            // declared on the destination `<w:document>`, Word rejects the Choice
            // prefix as undeclared. In that case, unwrap `mc:Fallback` so the
            // kept text box / drawing remains 100% valid in minimal templates.
            if name.namespace == Some(MC_NS) && name.local == "AlternateContent" {
                let dst_root = dst_tree.root_element();
                let mut choice_ok = true;
                for ch in src_tree.children(src)? {
                    if src_tree.is(ch, Some(MC_NS), "Choice")?
                        && let Some(req) = src_tree.attribute(ch, None, "Requires")?
                    {
                        for prefix in req.split_whitespace() {
                            if dst_tree.namespace_of_prefix(dst_root, prefix)?.is_none() {
                                choice_ok = false;
                                break;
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
                                pkg,
                                ids,
                                ignorable_ns,
                            );
                        }
                    }
                }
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

            for attr in src_tree.attributes(src)? {
                if let Some(ans) = attr.name.namespace
                    && is_ignorable_office_ext_ns(ans)
                    && !ignorable_ns.contains(ans)
                {
                    continue;
                }
                let aqname = attr_qname(&attr.name);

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

                // Remap footnote, endnote, and comment IDs.
                if name.namespace == Some(W)
                    && attr.name.namespace == Some(W)
                    && attr.name.local == "id"
                {
                    if name.local == "footnoteReference" {
                        let mapped = pkg.map_footnote_id(&attr.value);
                        dst_tree.set_attribute(dst, attr.name.namespace, &aqname, &mapped)?;
                        continue;
                    }
                    if name.local == "endnoteReference" {
                        let mapped = pkg.map_endnote_id(&attr.value);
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

            let children: Vec<NodeId> = src_tree.children(src)?.collect();
            for ch in children {
                if let Some(child_dst) =
                    import_kept_node(src_tree, dst_tree, ch, pkg, ids, ignorable_ns)?
                {
                    dst_tree.append(dst, child_dst)?;
                }
            }

            Ok(Some(dst))
        }
        _ => Ok(None),
    }
}

fn attr_qname(name: &crate::xml::Name<'_>) -> String {
    if name.prefix.is_empty() {
        name.local.to_string()
    } else {
        format!("{}:{}", name.prefix, name.local)
    }
}
