//! Extracts a Word `.docx` document's body into Tabellion's `Content` model.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path};

use crate::content::{
    Align, Block, Cell, Color, Content, Image, Inline, LinkTarget, List, ListItem, Marks, Math,
    Row, Source, Table, VerticalAlign,
};
use crate::view::{
    self, BlockKind, DrawingKind, NoteKind, RevisionKind, Revisions, StoryKind, StyleKind, Toggle,
    Views,
};
use crate::writer::Roles;
use crate::xml::{NodeId, Tree};
use crate::{Document, Error, ns};

use super::{ExtractOptions, ImageExtract};

const W: &str = ns::W;
const M: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";

/// Raw image bytes paired with their source part name and MIME content type.
type ExtractedImageMap = HashMap<usize, (Vec<u8>, Option<String>, Option<String>)>;

/// Extracts the body of `doc` into the structured [`Content`] model.
pub fn extract_content(doc: &mut Document, opts: &ExtractOptions) -> Result<Content, Error> {
    let main = doc.main_part().to_string();

    // Ensure views are built before inspecting parts/trees.
    let _ = doc.views()?;

    // Collect image bytes and footnote texts up front so we don't fight the borrow checker.
    let (image_parts, footnote_texts) = {
        let views = doc.views()?;
        let img_parts: Vec<(usize, Option<String>, Option<String>)> = views
            .images()
            .iter()
            .map(|im| (im.index, im.part.clone(), im.content_type.clone()))
            .collect();
        let fn_texts: HashMap<String, String> = views
            .notes()
            .iter()
            .filter(|n| n.kind == NoteKind::Footnote)
            .map(|n| (n.id.clone(), n.text.clone()))
            .collect();
        (img_parts, fn_texts)
    };

    let mut image_bytes: ExtractedImageMap = HashMap::new();
    for (idx, part, ct) in image_parts {
        if let Some(p) = part
            && let Ok(bytes) = doc.read_part(&p)
        {
            image_bytes.insert(idx, (bytes, Some(p), ct));
        }
    }

    // Read paragraph alignments, math nodes, and table XML metadata from main tree.
    let xml_meta = collect_main_xml_meta(doc, &main)?;

    let views = doc.views()?;
    let roles = match &opts.pack {
        Some(pack) => pack
            .resolve_roles(views.styles())
            .unwrap_or_else(|_| Roles::detect(views.styles())),
        None => Roles::detect(views.styles()),
    };

    let para_by_node: HashMap<NodeId, &view::Paragraph> = views
        .paragraphs()
        .iter()
        .filter(|p| p.location.story == StoryKind::Main)
        .map(|p| (p.node, p))
        .collect();

    let mut extractor = Extractor {
        views,
        opts,
        roles,
        image_bytes: &image_bytes,
        footnote_texts: &footnote_texts,
        xml_meta: &xml_meta,
        para_by_node,
        written_images: HashMap::new(),
        used_filenames: HashSet::new(),
        image_dir_created: false,
    };

    let blocks = extractor.extract_body()?;
    Ok(Content {
        blocks,
        table_styles: Vec::new(),
    })
}

/// Pre-collected XML metadata from the main document part that isn't directly on `Views`.
struct MainXmlMeta {
    para_align: HashMap<NodeId, Align>,
    para_display_math: HashMap<NodeId, String>,
    para_inline_maths: HashMap<NodeId, Vec<String>>,
    para_mark_deleted: HashSet<NodeId>,
    para_mark_inserted: HashSet<NodeId>,
    para_has_unrepresentable_xml: HashSet<NodeId>,
    tables: HashMap<NodeId, TableXml>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VMerge {
    None,
    Restart,
    Continue,
}

enum CellChildXml {
    Paragraph(NodeId),
    Table(NodeId),
}

struct CellXml {
    col_span: usize,
    v_merge: VMerge,
    cell_deleted: bool,
    cell_inserted: bool,
    vertical_align: Option<VerticalAlign>,
    shading: Option<Color>,
    children: Vec<CellChildXml>,
}

struct RowXml {
    is_header: bool,
    mark_deleted: bool,
    mark_inserted: bool,
    cells: Vec<CellXml>,
}

struct TableXml {
    style: Option<String>,
    rows: Vec<RowXml>,
    has_unrepresentable_xml: bool,
}

fn collect_main_xml_meta(doc: &mut Document, main: &str) -> Result<MainXmlMeta, Error> {
    let tree = doc.xml(main)?;
    let mut meta = MainXmlMeta {
        para_align: HashMap::new(),
        para_display_math: HashMap::new(),
        para_inline_maths: HashMap::new(),
        para_mark_deleted: HashSet::new(),
        para_mark_inserted: HashSet::new(),
        para_has_unrepresentable_xml: HashSet::new(),
        tables: HashMap::new(),
    };

    let Some(body) = tree.child(tree.root_element(), Some(W), "body")? else {
        return Ok(meta);
    };

    collect_xml_in_container(tree, body, &mut meta)?;
    Ok(meta)
}

fn collect_xml_in_container(
    tree: &Tree,
    container: NodeId,
    meta: &mut MainXmlMeta,
) -> Result<(), Error> {
    for child in tree.children(container)? {
        let Some(name) = tree.name(child)? else {
            continue;
        };
        if name.namespace != Some(W) {
            continue;
        }
        match name.local {
            "p" => collect_para_xml(tree, child, meta)?,
            "tbl" => {
                let _ = collect_table_xml(tree, child, meta)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn collect_para_xml(tree: &Tree, p: NodeId, meta: &mut MainXmlMeta) -> Result<(), Error> {
    if let Some(ppr) = tree.child(p, Some(W), "pPr")? {
        if let Some(jc) = tree.child(ppr, Some(W), "jc")?
            && let Some(val) = tree.attribute(jc, Some(W), "val")?
        {
            let align = match val.as_ref() {
                "left" | "start" => Some(Align::Left),
                "center" => Some(Align::Center),
                "right" | "end" => Some(Align::Right),
                "both" | "distribute" => Some(Align::Justify),
                _ => None,
            };
            if let Some(a) = align {
                meta.para_align.insert(p, a);
            }
        }
        if let Some(rpr) = tree.child(ppr, Some(W), "rPr")? {
            if tree.child(rpr, Some(W), "del")?.is_some()
                || tree.child(rpr, Some(W), "moveFrom")?.is_some()
            {
                meta.para_mark_deleted.insert(p);
            }
            if tree.child(rpr, Some(W), "ins")?.is_some()
                || tree.child(rpr, Some(W), "moveTo")?.is_some()
            {
                meta.para_mark_inserted.insert(p);
            }
        }
    }

    let mut inline_maths = Vec::new();
    for desc in tree.descendants(p)? {
        let Some(name) = tree.name(desc)? else {
            continue;
        };
        if name.namespace == Some(W) && matches!(name.local, "customXml" | "sdt" | "smartTag") {
            meta.para_has_unrepresentable_xml.insert(p);
        } else if name.namespace == Some(M) {
            if name.local == "oMathPara" {
                if let Some(omath) = tree.child(desc, Some(M), "oMath")?
                    && let Ok(xml) = tree.serialize_node(omath)
                {
                    meta.para_display_math.insert(p, xml);
                }
            } else if name.local == "oMath" {
                let inside_para = tree
                    .parent(desc)?
                    .and_then(|par| tree.name(par).ok().flatten())
                    .is_some_and(|nm| nm.namespace == Some(M) && nm.local == "oMathPara");
                if !inside_para && let Ok(xml) = tree.serialize_node(desc) {
                    inline_maths.push(xml);
                }
            }
        }
    }
    if !inline_maths.is_empty() {
        meta.para_inline_maths.insert(p, inline_maths);
    }
    Ok(())
}

fn collect_table_xml(tree: &Tree, tbl: NodeId, meta: &mut MainXmlMeta) -> Result<bool, Error> {
    let style = if let Some(tbl_pr) = tree.child(tbl, Some(W), "tblPr")?
        && let Some(ts) = tree.child(tbl_pr, Some(W), "tblStyle")?
    {
        tree.attribute(ts, Some(W), "val")?.map(|v| v.into_owned())
    } else {
        None
    };

    let mut rows = Vec::new();
    let mut has_unrepresentable_xml = false;

    for ch in tree.children(tbl)? {
        let Some(name) = tree.name(ch)? else {
            continue;
        };
        if name.namespace != Some(W) {
            continue;
        }
        if matches!(name.local, "sdt" | "customXml") {
            has_unrepresentable_xml = true;
            continue;
        }
        if name.local != "tr" {
            continue;
        }

        let mut is_header = false;
        let mut mark_deleted = false;
        let mut mark_inserted = false;
        if let Some(trpr) = tree.child(ch, Some(W), "trPr")? {
            if let Some(th) = tree.child(trpr, Some(W), "tblHeader")? {
                is_header = match tree.attribute(th, Some(W), "val")? {
                    None => true,
                    Some(v) => {
                        !(v == "0"
                            || v.eq_ignore_ascii_case("false")
                            || v.eq_ignore_ascii_case("off"))
                    }
                };
            }
            mark_deleted = tree.child(trpr, Some(W), "del")?.is_some()
                || tree.child(trpr, Some(W), "moveFrom")?.is_some();
            mark_inserted = tree.child(trpr, Some(W), "ins")?.is_some()
                || tree.child(trpr, Some(W), "moveTo")?.is_some();
        }

        let mut cells = Vec::new();
        for tc in tree.children(ch)? {
            let Some(tcn) = tree.name(tc)? else {
                continue;
            };
            if tcn.namespace != Some(W) {
                continue;
            }
            if matches!(tcn.local, "sdt" | "customXml") {
                has_unrepresentable_xml = true;
                continue;
            }
            if tcn.local != "tc" {
                continue;
            }

            let mut col_span = 1usize;
            let mut v_merge = VMerge::None;
            let mut cell_deleted = false;
            let mut cell_inserted = false;
            let mut vertical_align = None;
            let mut shading = None;

            if let Some(tcpr) = tree.child(tc, Some(W), "tcPr")? {
                if let Some(gs) = tree.child(tcpr, Some(W), "gridSpan")?
                    && let Some(v) = tree.attribute(gs, Some(W), "val")?
                    && let Ok(n) = v.parse::<usize>()
                    && n > 0
                {
                    col_span = n;
                }
                if let Some(vm) = tree.child(tcpr, Some(W), "vMerge")? {
                    v_merge = match tree.attribute(vm, Some(W), "val")? {
                        Some(v) if v.eq_ignore_ascii_case("restart") => VMerge::Restart,
                        _ => VMerge::Continue,
                    };
                }
                cell_deleted = tree.child(tcpr, Some(W), "cellDel")?.is_some();
                cell_inserted = tree.child(tcpr, Some(W), "cellIns")?.is_some();
                if let Some(va) = tree.child(tcpr, Some(W), "vAlign")?
                    && let Some(v) = tree.attribute(va, Some(W), "val")?
                {
                    vertical_align = match v.as_ref() {
                        "top" => Some(VerticalAlign::Top),
                        "center" => Some(VerticalAlign::Center),
                        "bottom" => Some(VerticalAlign::Bottom),
                        _ => None,
                    };
                }
                if let Some(shd) = tree.child(tcpr, Some(W), "shd")?
                    && let Some(fill) = tree.attribute(shd, Some(W), "fill")?
                    && !fill.eq_ignore_ascii_case("auto")
                    && let Ok(c) = Color::new(&fill)
                {
                    shading = Some(c);
                }
            }

            let mut children = Vec::new();
            for item in tree.children(tc)? {
                let Some(inm) = tree.name(item)? else {
                    continue;
                };
                if inm.namespace != Some(W) {
                    continue;
                }
                match inm.local {
                    "p" => {
                        collect_para_xml(tree, item, meta)?;
                        children.push(CellChildXml::Paragraph(item));
                    }
                    "tbl" => {
                        if collect_table_xml(tree, item, meta)? {
                            has_unrepresentable_xml = true;
                        }
                        children.push(CellChildXml::Table(item));
                    }
                    "sdt" | "customXml" => {
                        has_unrepresentable_xml = true;
                    }
                    _ => {}
                }
            }

            cells.push(CellXml {
                col_span,
                v_merge,
                cell_deleted,
                cell_inserted,
                vertical_align,
                shading,
                children,
            });
        }

        rows.push(RowXml {
            is_header,
            mark_deleted,
            mark_inserted,
            cells,
        });
    }

    meta.tables.insert(
        tbl,
        TableXml {
            style,
            rows,
            has_unrepresentable_xml,
        },
    );
    Ok(has_unrepresentable_xml)
}

struct Extractor<'a> {
    views: &'a Views,
    opts: &'a ExtractOptions,
    roles: Roles,
    image_bytes: &'a ExtractedImageMap,
    footnote_texts: &'a HashMap<String, String>,
    xml_meta: &'a MainXmlMeta,
    para_by_node: HashMap<NodeId, &'a view::Paragraph>,
    written_images: HashMap<usize, String>,
    used_filenames: HashSet<String>,
    image_dir_created: bool,
}

/// Intermediate representation of a caption paragraph for pairing with a figure or table.
struct CaptionInfo {
    kind: CaptionKind,
    caption: Vec<Inline>,
    label: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaptionKind {
    Figure,
    Table,
    Other,
}

enum LogicalBlock {
    /// A single non-paragraph block or an unrepresentable paragraph block.
    Single(usize),
    /// One or more consecutive representable paragraphs joined by removed
    /// paragraph marks under the active revision view (`start..=end`).
    /// Effective paragraph properties (numbering, level, style, alignment)
    /// come from the surviving tail paragraph `blocks[end]`.
    Paragraph { start: usize, end: usize },
}

impl<'a> Extractor<'a> {
    fn para_is_unrepresentable(&self, node: NodeId, content: &[view::Inline]) -> bool {
        is_unrepresentable_paragraph(content)
            || self.para_has_unrepresentable_math(node)
            || self.xml_meta.para_has_unrepresentable_xml.contains(&node)
    }

    fn build_logical_blocks(&self, blocks: &[view::Block]) -> Vec<LogicalBlock> {
        let mut logical = Vec::with_capacity(blocks.len());
        let mut i = 0;
        while i < blocks.len() {
            let blk = &blocks[i];
            if blk.kind != BlockKind::Paragraph
                || self.para_is_unrepresentable(blk.node, &blk.content)
            {
                logical.push(LogicalBlock::Single(i));
                i += 1;
                continue;
            }
            let start = i;
            let mut end = i;
            while self.para_mark_removed(blocks[end].node)
                && end + 1 < blocks.len()
                && blocks[end + 1].kind == BlockKind::Paragraph
                && !self.para_is_unrepresentable(blocks[end + 1].node, &blocks[end + 1].content)
            {
                end += 1;
            }
            logical.push(LogicalBlock::Paragraph { start, end });
            i = end + 1;
        }
        logical
    }

    fn extract_joined_inlines(
        &mut self,
        blocks: &[view::Block],
        start: usize,
        end: usize,
        is_heading: bool,
    ) -> Result<Vec<Inline>, Error> {
        let mut merged =
            self.extract_inlines(&blocks[start].content, blocks[start].node, is_heading)?;
        for blk in &blocks[start + 1..=end] {
            let next_inlines = self.extract_inlines(&blk.content, blk.node, is_heading)?;
            extend_inlines_coalesced(&mut merged, next_inlines);
        }
        Ok(merged)
    }

    fn extract_body(&mut self) -> Result<Vec<Block>, Error> {
        let blocks = self.views.blocks();
        let logical = self.build_logical_blocks(blocks);
        let mut out: Vec<Block> = Vec::new();
        let mut li = 0;

        while li < logical.len() {
            match logical[li] {
                LogicalBlock::Single(bi) => {
                    let blk = &blocks[bi];
                    match blk.kind {
                        BlockKind::Section | BlockKind::Bookmark => {
                            li += 1;
                        }
                        BlockKind::ContentControl | BlockKind::Other | BlockKind::Paragraph => {
                            out.push(Block::Keep {
                                id: blk.id.to_string(),
                            });
                            li += 1;
                        }
                        BlockKind::Table => {
                            if self.table_has_unrepresentable(blk.node) {
                                out.push(Block::Keep {
                                    id: blk.id.to_string(),
                                });
                            } else {
                                let tbl = self.extract_table(blk)?;
                                out.push(Block::Table(tbl));
                            }
                            li += 1;
                        }
                    }
                }
                LogicalBlock::Paragraph { start, end } => {
                    let tail = &blocks[end];

                    // Check if this is a list item run (after paragraph-mark joining).
                    if tail.numbering.is_some() && tail.level.is_none() {
                        let (lists, next_li) = self.extract_list(&logical, blocks, li)?;
                        for list in lists {
                            out.push(Block::List(list));
                        }
                        li = next_li;
                        continue;
                    }

                    // Joined paragraph (multiple source paragraphs merged by revision marks).
                    if start < end {
                        if let Some(level) = tail.level {
                            let merged_inlines =
                                self.extract_joined_inlines(blocks, start, end, true)?;
                            let label = find_ref_label(&tail.content);
                            out.push(Block::Heading {
                                level: level.clamp(1, 9),
                                content: merged_inlines,
                                label,
                            });
                        } else {
                            let merged_inlines =
                                self.extract_joined_inlines(blocks, start, end, false)?;
                            let style = self.paragraph_style_name(
                                tail.style.as_deref(),
                                tail.style_name.as_deref(),
                            );
                            let align = self.xml_meta.para_align.get(&tail.node).copied();
                            out.push(Block::Paragraph {
                                style,
                                align,
                                content: merged_inlines,
                            });
                        }
                        li += 1;
                        continue;
                    }

                    let blk = &blocks[start];

                    // Check if this is a table caption immediately preceding a representable table.
                    if let Some(cap) = self.try_parse_caption(blk)?
                        && cap.kind == CaptionKind::Table
                        && li + 1 < logical.len()
                        && let LogicalBlock::Single(next_bi) = logical[li + 1]
                        && blocks[next_bi].kind == BlockKind::Table
                        && !self.table_has_unrepresentable(blocks[next_bi].node)
                    {
                        let mut tbl = self.extract_table(&blocks[next_bi])?;
                        tbl.caption = Some(cap.caption);
                        tbl.label = cap.label;
                        out.push(Block::Table(tbl));
                        li += 2;
                        continue;
                    }

                    // Check if this is an image-only paragraph followed by a Figure caption.
                    if let Some(img) = self.try_extract_sole_image(blk)? {
                        if li + 1 < logical.len()
                            && let LogicalBlock::Paragraph { start: ns, end: ne } = logical[li + 1]
                            && ns == ne
                            && let Some(cap) = self.try_parse_caption(&blocks[ns])?
                            && cap.kind == CaptionKind::Figure
                        {
                            out.push(Block::Figure {
                                image: img,
                                caption: cap.caption,
                                label: cap.label,
                            });
                            li += 2;
                            continue;
                        }
                        out.push(Block::Image { image: img });
                        li += 1;
                        continue;
                    }

                    // Check if this is a Figure caption immediately preceding an image-only paragraph.
                    if let Some(cap) = self.try_parse_caption(blk)?
                        && cap.kind == CaptionKind::Figure
                        && li + 1 < logical.len()
                        && let LogicalBlock::Paragraph { start: ns, end: ne } = logical[li + 1]
                        && ns == ne
                        && let Some(img) = self.try_extract_sole_image(&blocks[ns])?
                    {
                        out.push(Block::Figure {
                            image: img,
                            caption: cap.caption,
                            label: cap.label,
                        });
                        li += 2;
                        continue;
                    }

                    if let Some(b) = self.extract_paragraph_block(blk)? {
                        out.push(b);
                    }
                    li += 1;
                }
            }
        }

        Ok(out)
    }

    fn extract_paragraph_block(&mut self, blk: &view::Block) -> Result<Option<Block>, Error> {
        // Pure page break?
        if is_pure_page_break(&blk.content, self.opts.revisions) {
            return Ok(Some(Block::PageBreak));
        }

        // Display equation? Either `m:oMathPara` with no visible text, or a single
        // `m:oMath` whose only surrounding text is whitespace / `(SEQ Equation)`.
        if let Some(omml) = self.xml_meta.para_display_math.get(&blk.node)
            && !has_visible_text(&blk.content, self.opts.revisions)
        {
            let label = find_ref_label(&blk.content);
            return Ok(Some(Block::Equation {
                math: Math::omml(omml),
                label,
            }));
        }
        if let Some(maths) = self.xml_meta.para_inline_maths.get(&blk.node)
            && maths.len() == 1
            && is_standalone_equation_para(&blk.content, self.opts.revisions)
        {
            let label = find_ref_label(&blk.content);
            return Ok(Some(Block::Equation {
                math: Math::omml(&maths[0]),
                label,
            }));
        }

        // Heading?
        if let Some(level) = blk.level {
            let inlines = self.extract_inlines(&blk.content, blk.node, true)?;
            let label = find_ref_label(&blk.content);
            return Ok(Some(Block::Heading {
                level: level.clamp(1, 9),
                content: inlines,
                label,
            }));
        }

        let inlines = self.extract_inlines(&blk.content, blk.node, false)?;
        let style = self.paragraph_style_name(blk.style.as_deref(), blk.style_name.as_deref());
        let align = self.xml_meta.para_align.get(&blk.node).copied();

        Ok(Some(Block::Paragraph {
            style,
            align,
            content: inlines,
        }))
    }

    fn paragraph_style_name(
        &self,
        style_id: Option<&str>,
        style_name: Option<&str>,
    ) -> Option<String> {
        let name = style_name.or(style_id)?;
        // Default body styles map to None.
        if name.eq_ignore_ascii_case("Normal")
            || name.eq_ignore_ascii_case("Body Text")
            || name.eq_ignore_ascii_case("Default Paragraph Font")
        {
            return None;
        }
        if let Some(body_id) = self.roles.get(crate::writer::Role::Body)
            && (style_id == Some(body_id) || name.eq_ignore_ascii_case(body_id))
        {
            return None;
        }
        Some(name.to_string())
    }

    fn is_caption_style(&self, blk: &view::Block) -> bool {
        if let Some(cap_id) = self.roles.get(crate::writer::Role::Caption)
            && (blk.style.as_deref() == Some(cap_id)
                || blk
                    .style_name
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(cap_id)))
        {
            return true;
        }
        blk.style_name
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("caption"))
            || blk
                .style
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("Caption"))
    }

    fn try_parse_caption(&mut self, blk: &view::Block) -> Result<Option<CaptionInfo>, Error> {
        // Look for a SEQ field inside the paragraph.
        let mut seq_kind: Option<CaptionKind> = None;
        let mut seq_end_idx: Option<usize> = None;
        let mut field_depth = 0usize;
        let mut in_seq = false;

        let fig_word = self
            .opts
            .pack
            .as_ref()
            .and_then(|p| p.captions.figure.as_deref())
            .unwrap_or("Figure");
        let tbl_word = self
            .opts
            .pack
            .as_ref()
            .and_then(|p| p.captions.table.as_deref())
            .unwrap_or("Table");

        for (idx, item) in blk.content.iter().enumerate() {
            match item {
                view::Inline::FieldStart { code, .. } => {
                    if field_depth == 0 {
                        let trimmed = code.trim();
                        let mut parts = trimmed.split_whitespace();
                        if parts.next().is_some_and(|k| k.eq_ignore_ascii_case("SEQ"))
                            && let Some(ident) = parts.next()
                        {
                            let clean = ident.trim_matches('"');
                            if clean.eq_ignore_ascii_case(fig_word)
                                || clean.eq_ignore_ascii_case("Figure")
                            {
                                seq_kind = Some(CaptionKind::Figure);
                            } else if clean.eq_ignore_ascii_case(tbl_word)
                                || clean.eq_ignore_ascii_case("Table")
                            {
                                seq_kind = Some(CaptionKind::Table);
                            } else {
                                seq_kind = Some(CaptionKind::Other);
                            }
                            in_seq = true;
                        }
                    }
                    field_depth += 1;
                }
                view::Inline::FieldEnd { .. } => {
                    field_depth = field_depth.saturating_sub(1);
                    if field_depth == 0 && in_seq {
                        seq_end_idx = Some(idx);
                        break;
                    }
                }
                _ => {}
            }
        }

        let Some(kind) = seq_kind else {
            // Also allow caption-styled paragraphs starting with "Figure N:" or "Table N:"
            if !self.is_caption_style(blk) {
                return Ok(None);
            }
            let txt = blk.text.trim();
            if let Some(rest) =
                strip_caption_prefix(txt, fig_word).or_else(|| strip_caption_prefix(txt, "Figure"))
            {
                return Ok(Some(CaptionInfo {
                    kind: CaptionKind::Figure,
                    caption: vec![Inline::text(rest)],
                    label: find_ref_label(&blk.content),
                }));
            }
            if let Some(rest) =
                strip_caption_prefix(txt, tbl_word).or_else(|| strip_caption_prefix(txt, "Table"))
            {
                return Ok(Some(CaptionInfo {
                    kind: CaptionKind::Table,
                    caption: vec![Inline::text(rest)],
                    label: find_ref_label(&blk.content),
                }));
            }
            return Ok(None);
        };

        let label = find_ref_label(&blk.content);
        let tail_slice = match seq_end_idx {
            Some(pos) if pos + 1 < blk.content.len() => &blk.content[pos + 1..],
            _ => &[],
        };
        let mut caption = self.extract_inlines(tail_slice, blk.node, true)?;
        strip_leading_separator(&mut caption);

        Ok(Some(CaptionInfo {
            kind,
            caption,
            label,
        }))
    }

    fn try_extract_sole_image(&mut self, blk: &view::Block) -> Result<Option<Image>, Error> {
        let mut pic_idx: Option<usize> = None;
        for item in &blk.content {
            match item {
                view::Inline::Text {
                    text,
                    toggles,
                    revision,
                    ..
                } => {
                    if toggles.has(Toggle::Hidden)
                        || !include_revision(revision.as_ref(), self.opts.revisions)
                    {
                        continue;
                    }
                    if !text.trim().is_empty() {
                        return Ok(None);
                    }
                }
                view::Inline::Drawing {
                    kind: DrawingKind::Picture,
                    image: Some(idx),
                    ..
                } => {
                    if pic_idx.is_some() {
                        return Ok(None);
                    }
                    pic_idx = Some(*idx);
                }
                view::Inline::Drawing { .. }
                | view::Inline::Math { .. }
                | view::Inline::NoteReference { .. }
                | view::Inline::Opaque { .. } => return Ok(None),
                _ => {}
            }
        }
        let Some(idx) = pic_idx else {
            return Ok(None);
        };
        self.build_image(idx).map(Some)
    }

    fn extract_list(
        &mut self,
        logical: &[LogicalBlock],
        blocks: &[view::Block],
        start_li: usize,
    ) -> Result<(Vec<List>, usize), Error> {
        let mut flat: Vec<(u8, bool, Vec<Inline>)> = Vec::new();
        let mut li = start_li;
        let first_tail = match logical[start_li] {
            LogicalBlock::Paragraph { end, .. } => &blocks[end],
            LogicalBlock::Single(bi) => &blocks[bi],
        };
        let first_ordered = self.is_ordered_numbering(first_tail.numbering.as_ref());

        while li < logical.len() {
            let LogicalBlock::Paragraph { start, end } = logical[li] else {
                break;
            };
            let tail = &blocks[end];
            if tail.level.is_some() {
                break;
            }
            let Some(num) = &tail.numbering else {
                break;
            };
            let ordered = self.is_ordered_numbering(Some(num));
            // If we're back at level 0 and orderedness flips, start a new list block.
            if num.level == 0 && !flat.is_empty() && ordered != first_ordered {
                break;
            }
            let inlines = self.extract_joined_inlines(blocks, start, end, false)?;
            flat.push((num.level, ordered, inlines));
            li += 1;
        }

        let mut lists = Vec::new();
        let mut pos = 0;
        while pos < flat.len() {
            let min_lvl = flat[pos].0;
            lists.push(build_nested_list(&flat, &mut pos, min_lvl));
        }
        Ok((lists, li))
    }

    fn is_ordered_numbering(&self, num: Option<&view::NumberingRef>) -> bool {
        let Some(nr) = num else {
            return false;
        };
        let numbering = self.views.numbering();
        let Some(inst) = numbering.instances.iter().find(|i| i.id == nr.id) else {
            return false;
        };
        let Some(def_id) = inst.definition.as_deref() else {
            return false;
        };
        let Some(def) = numbering.definitions.iter().find(|d| d.id == def_id) else {
            return false;
        };
        let Some(lvl) = def.levels.iter().find(|l| l.level == nr.level) else {
            return false;
        };
        !lvl.format
            .as_deref()
            .is_some_and(|f| f.eq_ignore_ascii_case("bullet"))
    }

    fn para_has_unrepresentable_math(&self, node: NodeId) -> bool {
        if let Some(omml) = self.xml_meta.para_display_math.get(&node)
            && super::emit_typst::try_omml_to_typst(omml).is_none()
        {
            return true;
        }
        if let Some(maths) = self.xml_meta.para_inline_maths.get(&node)
            && maths
                .iter()
                .any(|omml| super::emit_typst::try_omml_to_typst(omml).is_none())
        {
            return true;
        }
        false
    }

    fn para_mark_removed(&self, node: NodeId) -> bool {
        match self.opts.revisions {
            Revisions::Accepted => self.xml_meta.para_mark_deleted.contains(&node),
            Revisions::Rejected => self.xml_meta.para_mark_inserted.contains(&node),
            Revisions::Current => false,
        }
    }

    fn row_included(&self, row: &RowXml) -> bool {
        match self.opts.revisions {
            Revisions::Accepted => !row.mark_deleted,
            Revisions::Rejected => !row.mark_inserted,
            Revisions::Current => true,
        }
    }

    fn cell_included(&self, cell: &CellXml) -> bool {
        match self.opts.revisions {
            Revisions::Accepted => !cell.cell_deleted,
            Revisions::Rejected => !cell.cell_inserted,
            Revisions::Current => true,
        }
    }

    fn table_has_unrepresentable(&self, tbl_node: NodeId) -> bool {
        let Some(tbl_xml) = self.xml_meta.tables.get(&tbl_node) else {
            return false;
        };
        if tbl_xml.has_unrepresentable_xml {
            return true;
        }
        for row in &tbl_xml.rows {
            for cell in &row.cells {
                for ch in &cell.children {
                    match ch {
                        CellChildXml::Paragraph(p_node) => {
                            let content = self
                                .para_by_node
                                .get(p_node)
                                .map(|p| p.content.as_slice())
                                .unwrap_or(&[]);
                            if self.para_is_unrepresentable(*p_node, content) {
                                return true;
                            }
                        }
                        CellChildXml::Table(nested) => {
                            if self.table_has_unrepresentable(*nested) {
                                return true;
                            }
                        }
                    }
                }
            }
        }
        false
    }

    fn extract_table(&mut self, blk: &view::Block) -> Result<Table, Error> {
        self.extract_table_xml(blk.node)
    }

    fn extract_table_xml(&mut self, tbl_node: NodeId) -> Result<Table, Error> {
        let tbl_xml = self
            .xml_meta
            .tables
            .get(&tbl_node)
            .ok_or_else(|| Error::Invalid("table XML metadata not found".into()))?;

        let mut rows: Vec<Row> = Vec::new();
        let mut header_rows = 0usize;
        let mut counting_headers = true;
        // Maps logical column index -> (row_idx, cell_idx) of an open vertical merge.
        let mut active_vmerge: HashMap<usize, (usize, usize)> = HashMap::new();

        for row_xml in &tbl_xml.rows {
            if !self.row_included(row_xml) {
                continue;
            }
            if counting_headers && row_xml.is_header {
                header_rows += 1;
            } else {
                counting_headers = false;
            }

            let r_idx = rows.len();
            let mut row_cells: Vec<Cell> = Vec::new();
            let mut col = 0usize;
            let mut incremented: HashSet<(usize, usize)> = HashSet::new();

            for cell_xml in &row_xml.cells {
                if !self.cell_included(cell_xml) {
                    continue;
                }
                let span = cell_xml.col_span.max(1);
                if cell_xml.v_merge == VMerge::Continue {
                    if let Some(&origin) = active_vmerge.get(&col)
                        && incremented.insert(origin)
                    {
                        rows[origin.0].cells[origin.1].row_span += 1;
                    }
                    col += span;
                    continue;
                }

                let cell_blocks = self.extract_cell_blocks(&cell_xml.children)?;

                let cell_align = if cell_blocks.len() == 1
                    && let Block::Paragraph { align: Some(a), .. } = &cell_blocks[0]
                {
                    Some(*a)
                } else {
                    None
                };

                let c_idx = row_cells.len();
                row_cells.push(Cell {
                    content: cell_blocks,
                    row_span: 1,
                    column_span: span,
                    align: cell_align,
                    vertical_align: cell_xml.vertical_align,
                    shading: cell_xml.shading.clone(),
                    borders: None,
                });

                for c in col..col + span {
                    if cell_xml.v_merge == VMerge::Restart {
                        active_vmerge.insert(c, (r_idx, c_idx));
                    } else {
                        active_vmerge.remove(&c);
                    }
                }
                col += span;
            }

            rows.push(Row { cells: row_cells });
        }

        let style = tbl_xml.style.as_deref().map(|sid| {
            self.views
                .styles()
                .find_of(StyleKind::Table, sid)
                .map(|s| s.name.clone())
                .unwrap_or_else(|| sid.to_string())
        });

        let header_rows = header_rows.min(rows.len());
        Ok(Table {
            rows,
            header_rows,
            first_column: false,
            style,
            widths: None,
            caption: None,
            label: None,
        })
    }

    fn extract_cell_blocks(&mut self, children: &[CellChildXml]) -> Result<Vec<Block>, Error> {
        let mut cell_blocks: Vec<Block> = Vec::new();
        let mut idx = 0usize;
        while idx < children.len() {
            match &children[idx] {
                CellChildXml::Paragraph(p_node) => {
                    if let Some(&p) = self.para_by_node.get(p_node) {
                        let mut inlines = self.extract_inlines(&p.content, p.node, false)?;
                        let mut end_idx = idx;
                        while self.para_mark_removed(*p_node)
                            && end_idx + 1 < children.len()
                            && let CellChildXml::Paragraph(next_node) = children[end_idx + 1]
                            && let Some(&next_p) = self.para_by_node.get(&next_node)
                        {
                            end_idx += 1;
                            let next_inlines =
                                self.extract_inlines(&next_p.content, next_p.node, false)?;
                            extend_inlines_coalesced(&mut inlines, next_inlines);
                            if !self.para_mark_removed(next_node) {
                                break;
                            }
                        }
                        let tail_node = match children[end_idx] {
                            CellChildXml::Paragraph(n) => n,
                            CellChildXml::Table(_) => *p_node,
                        };
                        let tail_p = self.para_by_node.get(&tail_node).copied().unwrap_or(p);
                        let align = self.xml_meta.para_align.get(&tail_node).copied();
                        let style = self.paragraph_style_name(
                            tail_p.style.as_deref(),
                            tail_p.style_name.as_deref(),
                        );
                        cell_blocks.push(Block::Paragraph {
                            style,
                            align,
                            content: inlines,
                        });
                        idx = end_idx + 1;
                    } else {
                        idx += 1;
                    }
                }
                CellChildXml::Table(nested_node) => {
                    let nested_tbl = self.extract_table_xml(*nested_node)?;
                    cell_blocks.push(Block::Table(nested_tbl));
                    idx += 1;
                }
            }
        }

        if cell_blocks.is_empty() {
            cell_blocks.push(Block::Paragraph {
                style: None,
                align: None,
                content: Vec::new(),
            });
        }
        Ok(cell_blocks)
    }

    fn extract_inlines(
        &mut self,
        items: &[view::Inline],
        para_node: NodeId,
        direct_only: bool,
    ) -> Result<Vec<Inline>, Error> {
        let mut out: Vec<Inline> = Vec::new();
        let mut math_cursor = 0usize;
        let mut i = 0;

        while i < items.len() {
            match &items[i] {
                view::Inline::Text {
                    text,
                    format,
                    toggles,
                    revision,
                } => {
                    if !toggles.has(Toggle::Hidden)
                        && include_revision(revision.as_ref(), self.opts.revisions)
                    {
                        let marks = self.extract_marks(format, toggles, direct_only);
                        push_inline_text(&mut out, text, marks);
                    }
                    i += 1;
                }
                view::Inline::HyperlinkStart { target, anchor } => {
                    let mut depth = 1usize;
                    let start = i + 1;
                    i += 1;
                    while i < items.len() && depth > 0 {
                        match &items[i] {
                            view::Inline::HyperlinkStart { .. } => depth += 1,
                            view::Inline::HyperlinkEnd => depth -= 1,
                            _ => {}
                        }
                        i += 1;
                    }
                    let end = if depth == 0 { i - 1 } else { i };
                    let inner = self.extract_inlines(&items[start..end], para_node, direct_only)?;
                    let link_target = if let Some(url) = target {
                        Some(LinkTarget::Url(url.clone()))
                    } else if let Some(anc) = anchor {
                        if let Some(lbl) = anc.strip_prefix("_Ref_") {
                            Some(LinkTarget::Label(lbl.to_string()))
                        } else {
                            Some(LinkTarget::Bookmark(anc.clone()))
                        }
                    } else {
                        None
                    };
                    if let Some(lt) = link_target {
                        out.push(Inline::Link {
                            target: lt,
                            content: inner,
                        });
                    } else {
                        out.extend(inner);
                    }
                }
                view::Inline::FieldStart { code, .. } => {
                    let mut depth = 1usize;
                    let start = i + 1;
                    i += 1;
                    while i < items.len() && depth > 0 {
                        match &items[i] {
                            view::Inline::FieldStart { .. } => depth += 1,
                            view::Inline::FieldEnd { .. } => depth -= 1,
                            _ => {}
                        }
                        i += 1;
                    }
                    let end = if depth == 0 { i - 1 } else { i };
                    if let Some(label) = parse_ref_field_label(code) {
                        out.push(Inline::Reference { label });
                    } else {
                        // Keep the rendered field result text.
                        let inner =
                            self.extract_inlines(&items[start..end], para_node, direct_only)?;
                        out.extend(inner);
                    }
                }
                view::Inline::NoteReference {
                    note: NoteKind::Footnote,
                    id,
                    ..
                } => {
                    if let Some(text) = self.footnote_texts.get(id) {
                        let content = if text.is_empty() {
                            Vec::new()
                        } else {
                            vec![Block::Paragraph {
                                style: None,
                                align: None,
                                content: vec![Inline::text(text)],
                            }]
                        };
                        out.push(Inline::Footnote { content });
                    }
                    i += 1;
                }
                view::Inline::Drawing {
                    kind: DrawingKind::Picture,
                    image: Some(idx),
                    ..
                } => {
                    let img = self.build_image(*idx)?;
                    out.push(Inline::Image { image: img });
                    i += 1;
                }
                view::Inline::Math { text } => {
                    let omml = self
                        .xml_meta
                        .para_inline_maths
                        .get(&para_node)
                        .and_then(|v| v.get(math_cursor))
                        .cloned();
                    math_cursor += 1;
                    if let Some(xml) = omml {
                        out.push(Inline::Math {
                            math: Math::omml(&xml),
                        });
                    } else if !text.is_empty() {
                        push_inline_text(&mut out, text, Marks::default());
                    }
                    i += 1;
                }
                view::Inline::Break { kind } if kind == "column" => {
                    out.push(Inline::LineBreak);
                    i += 1;
                }
                _ => {
                    i += 1;
                }
            }
        }

        Ok(out)
    }

    fn extract_marks(
        &self,
        format: &view::Format,
        toggles: &view::Toggles,
        direct_only: bool,
    ) -> Marks {
        let is_code_style = format.style.as_deref().is_some_and(|sid| {
            if let Some(code_id) = self.roles.get(crate::writer::Role::Code)
                && sid.eq_ignore_ascii_case(code_id)
            {
                return true;
            }
            if let Some(st) = self.views.styles().find_of(StyleKind::Character, sid) {
                let low = st.name.to_ascii_lowercase();
                low.contains("code") || low.contains("verbatim") || low.contains("monospace")
            } else {
                let low = sid.to_ascii_lowercase();
                low.contains("code") || low.contains("verbatim")
            }
        });
        let is_mono_font = format.font.as_deref().is_some_and(|f| {
            let low = f.to_ascii_lowercase();
            low.contains("courier")
                || low.contains("consolas")
                || low.contains("menlo")
                || low.contains("monaco")
                || low.contains("mono")
        });

        let color = format
            .color
            .as_deref()
            .filter(|c| !c.eq_ignore_ascii_case("auto"))
            .and_then(|c| Color::new(c).ok());

        let use_toggles = !direct_only || format.style.is_some();

        Marks {
            bold: (use_toggles && toggles.has(Toggle::Bold)) || format.bold == Some(true),
            italic: (use_toggles && toggles.has(Toggle::Italic)) || format.italic == Some(true),
            underline: format
                .underline
                .as_deref()
                .is_some_and(|u| !u.eq_ignore_ascii_case("none")),
            strike: (use_toggles && toggles.has(Toggle::Strike))
                || format.strike == Some(true)
                || format.double_strike == Some(true),
            superscript: format.superscript == Some(true),
            subscript: format.subscript == Some(true),
            small_caps: (use_toggles && toggles.has(Toggle::SmallCaps))
                || format.small_caps == Some(true),
            code: is_code_style || is_mono_font,
            color,
            highlight: None,
            size: format.size,
        }
    }

    fn build_image(&mut self, idx: usize) -> Result<Image, Error> {
        let view_img = self.views.images().get(idx);
        let width = view_img.and_then(|v| v.width);
        let height = view_img.and_then(|v| v.height);
        let alt = view_img
            .and_then(|v| v.alt.clone())
            .filter(|s| !s.is_empty());
        let title = view_img
            .and_then(|v| v.title.clone())
            .filter(|s| !s.is_empty());

        let (bytes, part, ct) = self
            .image_bytes
            .get(&idx)
            .ok_or_else(|| Error::Invalid(format!("embedded image #{idx} has no bytes")))?;

        let source = if let Some(extract) = &self.opts.extract_images {
            if let Some(rel) = self.written_images.get(&idx) {
                Source::File(rel.clone())
            } else {
                let filename = self.allocate_image_filename(idx, part.as_deref(), ct.as_deref());
                let rel =
                    write_extracted_image(extract, &filename, bytes, &mut self.image_dir_created)?;
                self.written_images.insert(idx, rel.clone());
                Source::File(rel)
            }
        } else {
            Source::Data(bytes.clone())
        };

        Ok(Image {
            source,
            fallback: None,
            width,
            height,
            alt,
            title,
        })
    }

    fn allocate_image_filename(
        &mut self,
        idx: usize,
        part: Option<&str>,
        content_type: Option<&str>,
    ) -> String {
        let raw_name = part
            .and_then(|p| p.rsplit('/').next())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                let ext = match content_type {
                    Some("image/png") => "png",
                    Some("image/jpeg") => "jpg",
                    Some("image/gif") => "gif",
                    Some("image/svg+xml") => "svg",
                    _ => "bin",
                };
                format!("image{}.{ext}", idx + 1)
            });

        let sanitized = sanitize_filename(&raw_name);
        if self.used_filenames.insert(sanitized.clone()) {
            return sanitized;
        }
        let (stem, ext) = match sanitized.rsplit_once('.') {
            Some((s, e)) => (s, Some(e)),
            None => (sanitized.as_str(), None),
        };
        let mut n = 2usize;
        loop {
            let candidate = match ext {
                Some(e) => format!("{stem}_{n}.{e}"),
                None => format!("{stem}_{n}"),
            };
            if self.used_filenames.insert(candidate.clone()) {
                return candidate;
            }
            n += 1;
        }
    }
}

/// Sanitizes an untrusted part filename into a single safe filename component
/// with no directory separators, no `..`, and no leading dots.
fn sanitize_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("image");
    let mut clean: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    while clean.starts_with('.') {
        clean.remove(0);
    }
    if clean.is_empty() || clean == "." || clean == ".." {
        clean = "image.bin".to_string();
    }
    clean
}

fn write_extracted_image(
    extract: &ImageExtract,
    filename: &str,
    bytes: &[u8],
    dir_created: &mut bool,
) -> Result<String, Error> {
    // Defense-in-depth: ensure filename is a single Normal path component.
    let mut comps = Path::new(filename).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => {}
        _ => {
            return Err(Error::Invalid(format!(
                "unsafe extracted image filename {filename:?}"
            )));
        }
    }

    if !*dir_created {
        std::fs::create_dir_all(&extract.dir).map_err(|e| Error::Io {
            action: "write",
            path: extract.dir.clone(),
            source: e,
        })?;
        *dir_created = true;
    }

    let dest = extract.dir.join(filename);
    std::fs::write(&dest, bytes).map_err(|e| Error::Io {
        action: "write",
        path: dest,
        source: e,
    })?;

    if extract.rel_prefix.is_empty() {
        Ok(filename.to_string())
    } else {
        Ok(format!(
            "{}/{filename}",
            extract.rel_prefix.trim_end_matches('/')
        ))
    }
}

fn include_revision(rev: Option<&view::Change>, mode: Revisions) -> bool {
    let Some(r) = rev else {
        return true;
    };
    match mode {
        Revisions::Accepted => !matches!(r.kind, RevisionKind::Deletion | RevisionKind::MoveFrom),
        Revisions::Rejected => !matches!(r.kind, RevisionKind::Insertion | RevisionKind::MoveTo),
        Revisions::Current => true,
    }
}

fn is_unrepresentable_paragraph(items: &[view::Inline]) -> bool {
    items.iter().any(|item| {
        matches!(
            item,
            view::Inline::ContentControlStart { .. }
                | view::Inline::Drawing {
                    kind: DrawingKind::TextBox
                        | DrawingKind::Chart
                        | DrawingKind::Diagram
                        | DrawingKind::Shape
                        | DrawingKind::Group
                        | DrawingKind::Canvas
                        | DrawingKind::Ink
                        | DrawingKind::Object
                        | DrawingKind::Other,
                    ..
                }
        )
    })
}

fn is_pure_page_break(items: &[view::Inline], revisions: Revisions) -> bool {
    let mut has_page_break = false;
    for item in items {
        match item {
            view::Inline::Break { kind } if kind == "page" => has_page_break = true,
            view::Inline::Text {
                text,
                toggles,
                revision,
                ..
            } => {
                if !toggles.has(Toggle::Hidden)
                    && include_revision(revision.as_ref(), revisions)
                    && !text.trim().is_empty()
                {
                    return false;
                }
            }
            view::Inline::Drawing { .. }
            | view::Inline::Math { .. }
            | view::Inline::NoteReference { .. } => return false,
            _ => {}
        }
    }
    has_page_break
}

fn has_visible_text(items: &[view::Inline], revisions: Revisions) -> bool {
    items.iter().any(|item| match item {
        view::Inline::Text {
            text,
            toggles,
            revision,
            ..
        } => {
            !toggles.has(Toggle::Hidden)
                && include_revision(revision.as_ref(), revisions)
                && !text.trim().is_empty()
        }
        view::Inline::Drawing { .. } | view::Inline::NoteReference { .. } => true,
        _ => false,
    })
}

fn is_standalone_equation_para(items: &[view::Inline], revisions: Revisions) -> bool {
    let mut in_field = 0usize;
    for item in items {
        match item {
            view::Inline::FieldStart { .. } => in_field += 1,
            view::Inline::FieldEnd { .. } => in_field = in_field.saturating_sub(1),
            view::Inline::Text {
                text,
                toggles,
                revision,
                ..
            } => {
                if in_field > 0
                    || toggles.has(Toggle::Hidden)
                    || !include_revision(revision.as_ref(), revisions)
                {
                    continue;
                }
                let t = text.trim();
                if t.is_empty() || t == "(" || t == ")" {
                    continue;
                }
                return false;
            }
            view::Inline::Drawing { .. } | view::Inline::NoteReference { .. } => return false,
            _ => {}
        }
    }
    true
}

fn find_ref_label(items: &[view::Inline]) -> Option<String> {
    for item in items {
        if let view::Inline::BookmarkStart { name } = item
            && let Some(lbl) = name.strip_prefix("_Ref_")
            && !lbl.is_empty()
            && lbl.chars().next().is_some_and(|c| c.is_alphabetic())
            && lbl.chars().count() <= 35
            && lbl
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
        {
            return Some(lbl.to_string());
        }
    }
    None
}

fn parse_ref_field_label(code: &str) -> Option<String> {
    let trimmed = code.trim();
    let mut parts = trimmed.split_whitespace();
    let kind = parts.next()?;
    if !kind.eq_ignore_ascii_case("REF") {
        return None;
    }
    let target = parts.next()?.trim_matches('"');
    let label = target.strip_prefix("_Ref_")?;
    if !label.is_empty()
        && label.chars().next().is_some_and(|c| c.is_alphabetic())
        && label.chars().count() <= 35
        && label
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
    {
        Some(label.to_string())
    } else {
        None
    }
}

fn strip_caption_prefix<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let rest = text
        .strip_prefix(word)
        .or_else(|| {
            if text.len() >= word.len() && text[..word.len()].eq_ignore_ascii_case(word) {
                Some(&text[word.len()..])
            } else {
                None
            }
        })?
        .trim_start();
    let after_num = rest.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    if after_num.len() == rest.len() {
        return None;
    }
    let after_sep = after_num
        .trim_start()
        .strip_prefix(':')
        .or_else(|| after_num.trim_start().strip_prefix('\u{2014}'))
        .or_else(|| after_num.trim_start().strip_prefix('-'))
        .unwrap_or(after_num);
    Some(after_sep.trim_start())
}

fn strip_leading_separator(inlines: &mut Vec<Inline>) {
    while let Some(first) = inlines.first_mut() {
        let Inline::Text { text, .. } = first else {
            break;
        };
        let stripped = text
            .trim_start()
            .strip_prefix(':')
            .or_else(|| text.trim_start().strip_prefix('\u{2014}'))
            .or_else(|| text.trim_start().strip_prefix('\u{2013}'))
            .or_else(|| text.trim_start().strip_prefix('-'))
            .or_else(|| text.trim_start().strip_prefix('.'))
            .map(str::trim_start)
            .unwrap_or_else(|| text.trim_start());
        if stripped.is_empty() {
            inlines.remove(0);
        } else {
            *text = stripped.to_string();
            break;
        }
    }
}

fn push_inline_text(out: &mut Vec<Inline>, text: &str, marks: Marks) {
    if text.is_empty() {
        return;
    }
    // Split on `\n` into LineBreak so both JSON, Typst, and Markdown see clean breaks.
    let mut parts = text.split('\n').peekable();
    while let Some(part) = parts.next() {
        if !part.is_empty() {
            if let Some(Inline::Text {
                text: prev,
                marks: prev_marks,
            }) = out.last_mut()
                && *prev_marks == marks
            {
                prev.push_str(part);
            } else {
                out.push(Inline::Text {
                    text: part.to_string(),
                    marks: marks.clone(),
                });
            }
        }
        if parts.peek().is_some() {
            out.push(Inline::LineBreak);
        }
    }
}

fn extend_inlines_coalesced(dst: &mut Vec<Inline>, src: Vec<Inline>) {
    for item in src {
        if let Inline::Text { text, marks } = item {
            push_inline_text(dst, &text, marks);
        } else {
            dst.push(item);
        }
    }
}

fn build_nested_list(flat: &[(u8, bool, Vec<Inline>)], pos: &mut usize, level: u8) -> List {
    let ordered = flat.get(*pos).is_some_and(|f| f.1);
    let mut items: Vec<ListItem> = Vec::new();

    while *pos < flat.len() {
        let (lvl, item_ordered, _) = &flat[*pos];
        if *lvl < level {
            break;
        }
        if *lvl == level && *item_ordered != ordered {
            break;
        }
        if *lvl > level {
            let sub = build_nested_list(flat, pos, *lvl);
            if let Some(last) = items.last_mut() {
                last.push_sub_list(sub);
            } else {
                items.push(ListItem {
                    content: Vec::new(),
                    list: Some(Box::new(sub)),
                    extra_lists: Vec::new(),
                });
            }
            continue;
        }
        let content = flat[*pos].2.clone();
        *pos += 1;
        let mut item = ListItem {
            content,
            list: None,
            extra_lists: Vec::new(),
        };
        while *pos < flat.len() && flat[*pos].0 > level {
            let sub = build_nested_list(flat, pos, flat[*pos].0);
            item.push_sub_list(sub);
        }
        items.push(item);
    }

    List { ordered, items }
}
