//! Rebuilding Table of Contents (`TOC`) and Table of Figures/Tables
//! (`TOC \c "..."`) fields without Word.
//!
//! Entries (text, outline or caption level, hyperlinks and `_Toc` bookmarks)
//! are rebuilt from the document's headings and captions while preserving
//! cached `PAGEREF` page numbers. When the computed entries already match
//! what the document holds, nothing is mutated so the part keeps its exact
//! bytes.

use std::collections::{HashMap, HashSet};

use crate::view::{ComputedList, StyleKind, Styles};
use crate::xml::{NodeId, Tree};
use crate::{Document, Error, ns};

use super::fields::words;
use super::xml::{attr, run_text};

const W: &str = ns::W;
const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";

/// Parsed switches of a `TOC` field code.
#[derive(Debug, Clone)]
struct TocSpec {
    /// Outline level range from `\o "min-max"` (1..=9).
    outline: Option<(u8, u8)>,
    /// Caption `SEQ` identifier from `\c "Figure"` / `\c "Table"`.
    caption: Option<String>,
    /// Custom style-to-level pairs from `\t "Style1,1,Style2,2"`.
    custom_styles: Vec<(String, u8)>,
    /// `\h`: wrap entries in internal hyperlinks.
    hyperlinks: bool,
    /// `\n` or `\n "min-max"`: suppress page numbers for levels in range.
    no_pages: Option<(u8, u8)>,
    /// `\u`: use paragraph outline levels.
    use_outline: bool,
}

impl TocSpec {
    fn parse(code: &str) -> Option<Self> {
        let w = words(code);
        if !w.first().is_some_and(|k| k.eq_ignore_ascii_case("TOC")) {
            return None;
        }
        let mut outline = None;
        let mut caption = None;
        let mut custom_styles = vec![];
        let mut hyperlinks = false;
        let mut no_pages = None;
        let mut use_outline = false;
        let mut i = 1;
        while i < w.len() {
            let sw = w[i].to_ascii_lowercase();
            match sw.as_str() {
                "\\o" => {
                    if let Some(arg) = w.get(i + 1)
                        && let Some(range) = parse_level_range(arg)
                    {
                        outline = Some(range);
                        i += 2;
                        continue;
                    }
                    outline = Some((1, 9));
                }
                "\\c" => {
                    if let Some(arg) = w.get(i + 1) {
                        caption = Some(arg.clone());
                        i += 2;
                        continue;
                    }
                }
                "\\t" => {
                    if let Some(arg) = w.get(i + 1) {
                        let parts: Vec<&str> = arg.split(',').map(str::trim).collect();
                        let mut k = 0;
                        while k + 1 < parts.len() {
                            if let Ok(lvl @ 1..=9) = parts[k + 1].parse::<u8>() {
                                custom_styles.push((parts[k].to_string(), lvl));
                            }
                            k += 2;
                        }
                        i += 2;
                        continue;
                    }
                }
                "\\h" => hyperlinks = true,
                "\\u" => use_outline = true,
                "\\n" => {
                    if let Some(arg) = w.get(i + 1)
                        && let Some(range) = parse_level_range(arg)
                    {
                        no_pages = Some(range);
                        i += 2;
                        continue;
                    }
                    no_pages = Some((1, 9));
                }
                // Known switches with an argument we skip cleanly.
                "\\a" | "\\b" | "\\d" | "\\f" | "\\l" | "\\p" | "\\s" | "\\*" => {
                    i += 2;
                    continue;
                }
                _ => {}
            }
            i += 1;
        }
        // Default outline levels 1..=9 when no \o, \c, or \t was given.
        if outline.is_none() && caption.is_none() && custom_styles.is_empty() {
            outline = Some((1, 9));
        }
        Some(TocSpec {
            outline,
            caption,
            custom_styles,
            hyperlinks,
            no_pages,
            use_outline,
        })
    }

    fn show_page(&self, level: u8) -> bool {
        match self.no_pages {
            Some((lo, hi)) => !(lo..=hi).contains(&level),
            None => true,
        }
    }
}

fn parse_level_range(s: &str) -> Option<(u8, u8)> {
    let s = s.trim();
    if let Some((a, b)) = s.split_once('-') {
        let lo = a.trim().parse::<u8>().ok()?.clamp(1, 9);
        let hi = b.trim().parse::<u8>().ok()?.clamp(1, 9);
        Some((lo.min(hi), lo.max(hi)))
    } else {
        let v = s.parse::<u8>().ok()?.clamp(1, 9);
        Some((v, v))
    }
}

/// A body paragraph candidate for a TOC or Table of Figures entry.
pub(crate) struct TocCandidate {
    pub node: NodeId,
    pub style_id: Option<String>,
    pub outline_level: Option<u8>,
    pub list_prefix: Option<String>,
    pub text: String,
    /// Lower-cased `SEQ` identifiers appearing inside this paragraph.
    pub seq_ids: Vec<String>,
    /// Existing `_Toc...` bookmark name on this paragraph, if any.
    pub existing_toc_bookmark: Option<String>,
}

/// A located `TOC` complex field spanning paragraphs `start_p..=end_p`
/// under one container (`w:body` or `w:sdtContent`).
struct TocField {
    code: String,
    spec: TocSpec,
    container: NodeId,
    start_p: NodeId,
    end_p: NodeId,
    /// The `<w:r>` holding `fldCharType="separate"`, if present.
    sep_run: Option<NodeId>,
    /// The `<w:fldChar w:fldCharType="separate"/>` node, if present.
    sep_mark: Option<NodeId>,
    /// The `<w:r>` holding `fldCharType="end"`.
    end_run: NodeId,
    /// The `<w:fldChar w:fldCharType="end"/>` node.
    end_mark: NodeId,
    /// All `<w:p>` elements spanned by the TOC field (inclusive).
    paragraphs: Vec<NodeId>,
}

/// An existing entry parsed from a TOC's cached result.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ExistingEntry {
    level: u8,
    text: String,
    anchor: Option<String>,
    page: Option<String>,
}

/// A newly computed TOC entry.
#[derive(Debug, Clone)]
struct NewEntry {
    level: u8,
    /// Prefix (e.g. heading list number) separated by a tab, if any.
    list_prefix: Option<String>,
    /// Display text of the heading or caption.
    text: String,
    /// Target paragraph `NodeId`.
    target_para: NodeId,
    /// Bookmark name `_Toc...` on the target paragraph.
    anchor: String,
    /// True if the `_Toc...` bookmark must be inserted on `target_para`.
    needs_bookmark: bool,
    /// Preserved or default page number for `PAGEREF`.
    page: String,
    /// Paragraph style id to apply (`TOC1`..`TOC9` or `TableofFigures`).
    style_id: String,
}

/// Rebuilds every `TOC` and `TOC \c "..."` field in the main body whose
/// entries differ from what the document currently holds. Returns the number
/// of TOC fields that changed.
pub(crate) fn update_tocs(
    doc: &mut Document,
    main: &str,
    styles: &Styles,
    list_contexts: &HashMap<NodeId, ComputedList>,
    default_tab_twips: i64,
    allow_protected: bool,
    protected_prefixes: &[String],
) -> Result<usize, Error> {
    let tocs = {
        let t = doc.xml(main)?;
        let Some(body) = t.child(t.root_element(), Some(W), "body")? else {
            return Ok(0);
        };
        find_tocs(t, body)?
    };
    if tocs.is_empty() {
        return Ok(0);
    }

    // Collect every existing bookmark name and highest bookmark id so any
    // newly generated `_Toc...` bookmarks never collide.
    let (mut existing_bm_names, mut next_bm_id, candidates) = {
        let t = doc.xml(main)?;
        let Some(body) = t.child(t.root_element(), Some(W), "body")? else {
            return Ok(0);
        };
        let toc_paras: HashSet<NodeId> = tocs
            .iter()
            .flat_map(|f| f.paragraphs.iter().copied())
            .collect();
        let (names, max_id) = scan_bookmarks(t, body)?;
        let cands = collect_candidates(t, body, styles, list_contexts, &toc_paras)?;
        (names, max_id.saturating_add(1), cands)
    };

    let mut next_toc_num: u64 = 100_000_001;
    let mut alloc_toc_name = |names: &mut HashSet<String>| -> String {
        loop {
            let name = format!("_Toc{next_toc_num}");
            next_toc_num += 1;
            if names.insert(name.to_ascii_lowercase()) {
                return name;
            }
        }
    };

    // Track bookmarks that actually exist in the document for each target
    // paragraph across multiple TOCs. Provisional names for a TOC that turns
    // out to be a no-op are not promoted here.
    let mut inserted_anchors: HashMap<NodeId, String> = HashMap::new();
    for c in &candidates {
        if let Some(bm) = &c.existing_toc_bookmark {
            inserted_anchors.insert(c.node, bm.clone());
        }
    }

    let mut changed = 0usize;

    for toc in tocs {
        if !allow_protected {
            let t = doc.xml(main)?;
            if toc_is_protected(t, &toc, protected_prefixes)? {
                continue;
            }
        }
        let (existing, cached_pages_by_anchor, cached_pages_by_text, existing_tab_pos) = {
            let t = doc.xml(main)?;
            read_existing_toc(t, &toc)?
        };
        let tab_pos = existing_tab_pos.unwrap_or(default_tab_twips);

        // Compute new entries for this TOC.
        let mut provisional_anchors: HashMap<NodeId, String> = HashMap::new();
        let mut new_entries: Vec<NewEntry> = vec![];
        for c in &candidates {
            let Some(level) = match_candidate(&toc.spec, c, styles) else {
                continue;
            };
            if c.text.trim().is_empty() {
                continue;
            }
            let (anchor, needs_bookmark) = if let Some(a) = inserted_anchors.get(&c.node) {
                (a.clone(), false)
            } else if let Some(a) = provisional_anchors.get(&c.node) {
                (a.clone(), false)
            } else {
                let a = alloc_toc_name(&mut existing_bm_names);
                provisional_anchors.insert(c.node, a.clone());
                (a, true)
            };
            let display = match &c.list_prefix {
                Some(lp) if !lp.is_empty() && toc.spec.caption.is_none() => {
                    format!("{lp}\t{}", c.text)
                }
                _ => c.text.clone(),
            };
            let page = cached_pages_by_anchor
                .get(&anchor.to_ascii_lowercase())
                .or_else(|| cached_pages_by_text.get(&display))
                .or_else(|| cached_pages_by_text.get(&c.text))
                .cloned()
                .unwrap_or_else(|| "1".into());
            let style_id = toc_style_id(styles, &toc.spec, level);
            new_entries.push(NewEntry {
                level,
                list_prefix: if toc.spec.caption.is_none() {
                    c.list_prefix.clone()
                } else {
                    None
                },
                text: c.text.clone(),
                target_para: c.node,
                anchor,
                needs_bookmark,
                page,
                style_id,
            });
        }

        // No-op check: if existing entries match new entries in count, level,
        // display text, and anchor (when hyperlinks/PAGEREF anchors exist),
        // touch nothing.
        if toc_matches(&existing, &new_entries) {
            continue;
        }

        // Apply edits to the main tree.
        let t = doc.xml(main)?;

        // 1. Insert any needed `_Toc...` bookmarks on target paragraphs, and
        //    record them as inserted so later TOCs reuse them safely.
        for e in &new_entries {
            if e.needs_bookmark && (toc.spec.hyperlinks || toc.spec.show_page(e.level)) {
                if !allow_protected
                    && super::protect::protected_ancestor(t, e.target_para, protected_prefixes)?
                        .is_some()
                {
                    continue;
                }
                insert_toc_bookmark(t, e.target_para, next_bm_id, &e.anchor)?;
                next_bm_id = next_bm_id.saturating_add(1);
                inserted_anchors.insert(e.target_para, e.anchor.clone());
            }
        }

        // 2. Rebuild the TOC result paragraphs.
        rebuild_toc_field(t, &toc, &new_entries, tab_pos)?;
        changed += 1;
    }

    Ok(changed)
}

fn toc_is_protected(
    t: &Tree,
    toc: &TocField,
    protected_prefixes: &[String],
) -> Result<bool, Error> {
    if super::protect::protected_ancestor(t, toc.container, protected_prefixes)?.is_some()
        || super::protect::protected_ancestor(t, toc.start_p, protected_prefixes)?.is_some()
        || super::protect::protected_ancestor(t, toc.end_p, protected_prefixes)?.is_some()
        || super::protect::protected_ancestor(t, toc.end_run, protected_prefixes)?.is_some()
    {
        return Ok(true);
    }
    for &p in &toc.paragraphs {
        if super::protect::protected_ancestor(t, p, protected_prefixes)?.is_some()
            || super::protect::protected_in_subtree(t, p, protected_prefixes)?.is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn toc_matches(existing: &[ExistingEntry], new_entries: &[NewEntry]) -> bool {
    if existing.len() != new_entries.len() {
        return false;
    }
    for (ex, nw) in existing.iter().zip(new_entries) {
        if ex.level != nw.level {
            return false;
        }
        let expected_text = match &nw.list_prefix {
            Some(lp) if !lp.is_empty() => format!("{lp}\t{}", nw.text),
            _ => nw.text.clone(),
        };
        if ex.text != expected_text {
            return false;
        }
        if let Some(ex_anchor) = &ex.anchor
            && !ex_anchor.eq_ignore_ascii_case(&nw.anchor)
        {
            return false;
        }
    }
    true
}

fn toc_style_id(styles: &Styles, spec: &TocSpec, level: u8) -> String {
    if spec.caption.is_some() {
        if let Some(s) = styles.find_of(StyleKind::Paragraph, "table of figures") {
            return s.id.clone();
        }
        return "TableofFigures".into();
    }
    let name = format!("toc {level}");
    if let Some(s) = styles.find_of(StyleKind::Paragraph, &name) {
        return s.id.clone();
    }
    format!("TOC{level}")
}

fn match_candidate(spec: &TocSpec, c: &TocCandidate, styles: &Styles) -> Option<u8> {
    if let Some(cap_id) = &spec.caption {
        let want = cap_id.to_ascii_lowercase();
        if c.seq_ids.iter().any(|id| id == &want) {
            return Some(1);
        }
        return None;
    }
    if let Some((lo, hi)) = spec.outline
        && let Some(lvl) = c.outline_level
        && (lo..=hi).contains(&lvl)
    {
        return Some(lvl);
    }
    if spec.use_outline
        && spec.outline.is_none()
        && let Some(lvl) = c.outline_level
    {
        return Some(lvl);
    }
    if !spec.custom_styles.is_empty()
        && let Some(para_style) = c.style_id.as_deref()
    {
        for (name, lvl) in &spec.custom_styles {
            if let Some(s) = styles.find_of(StyleKind::Paragraph, name)
                && s.id == para_style
            {
                return Some(*lvl);
            }
            if para_style.eq_ignore_ascii_case(name) {
                return Some(*lvl);
            }
        }
    }
    None
}

/// Scans the body for top-level `TOC` complex fields (directly in `w:body` or
/// inside a `w:sdt`/`w:sdtContent`).
fn find_tocs(t: &Tree, body: NodeId) -> Result<Vec<TocField>, Error> {
    let mut containers = vec![body];
    for child in t.elements(body)? {
        if t.is(child, Some(W), "sdt")?
            && let Some(content) = t.child(child, Some(W), "sdtContent")?
        {
            containers.push(content);
        }
    }
    let mut out = vec![];
    for container in containers {
        let paras: Vec<NodeId> = t
            .elements(container)?
            .filter(|&n| t.is(n, Some(W), "p").unwrap_or(false))
            .collect();
        struct ActiveToc {
            code: String,
            start_p: NodeId,
            sep: Option<(NodeId, NodeId)>,
            paragraphs: Vec<NodeId>,
        }
        let mut depth: usize = 0;
        let mut active: Option<ActiveToc> = None;
        for &p in &paras {
            if let Some(ref mut a) = active {
                a.paragraphs.push(p);
            }
            let mut stack: Vec<NodeId> = t.elements(p)?.collect();
            stack.reverse();
            while let Some(n) = stack.pop() {
                let Some(name) = t.name(n)? else { continue };
                if name.namespace == Some(MC) && name.local == "Fallback" {
                    continue;
                }
                if name.namespace == Some(W) {
                    match name.local {
                        "txbxContent" | "del" | "moveFrom" | "delInstrText" => continue,
                        "fldChar" => {
                            match t.attribute(n, Some(W), "fldCharType")?.as_deref() {
                                Some("begin") => {
                                    if depth == 0 && active.is_none() {
                                        active = Some(ActiveToc {
                                            code: String::new(),
                                            start_p: p,
                                            sep: None,
                                            paragraphs: vec![p],
                                        });
                                    }
                                    depth += 1;
                                }
                                Some("separate") => {
                                    if depth == 1
                                        && let Some(ref mut a) = active
                                        && a.sep.is_none()
                                        && let Some(sep_run) = t.parent(n)?
                                    {
                                        a.sep = Some((sep_run, n));
                                    }
                                }
                                Some("end") => {
                                    if depth == 1
                                        && let Some(a) = active.take()
                                        && let Some(spec) = TocSpec::parse(&a.code)
                                        && let Some(end_run) = t.parent(n)?
                                    {
                                        // Only rebuild TOCs whose field boundary runs sit
                                        // directly in their paragraphs (skip TOCs wrapped inside
                                        // pending tracked revisions such as `<w:ins>`).
                                        let sep_direct = match a.sep {
                                            Some((r, _)) => t.parent(r)? == Some(a.start_p),
                                            None => true,
                                        };
                                        let end_direct = t.parent(end_run)? == Some(p);
                                        if sep_direct && end_direct {
                                            out.push(TocField {
                                                code: a.code,
                                                spec,
                                                container,
                                                start_p: a.start_p,
                                                end_p: p,
                                                sep_run: a.sep.map(|(r, _)| r),
                                                sep_mark: a.sep.map(|(_, m)| m),
                                                end_run,
                                                end_mark: n,
                                                paragraphs: a.paragraphs,
                                            });
                                        }
                                    }
                                    depth = depth.saturating_sub(1);
                                }
                                _ => {}
                            }
                            continue;
                        }
                        "instrText" => {
                            if depth == 1
                                && let Some(ref mut a) = active
                                && a.sep.is_none()
                            {
                                a.code.push_str(&t.text_content(n)?);
                            }
                            continue;
                        }
                        _ => {}
                    }
                }
                let kids: Vec<NodeId> = t.elements(n)?.collect();
                for k in kids.into_iter().rev() {
                    stack.push(k);
                }
            }
        }
    }
    Ok(out)
}

fn scan_bookmarks(t: &Tree, body: NodeId) -> Result<(HashSet<String>, u64), Error> {
    let mut names = HashSet::new();
    let mut max_id = 0u64;
    for n in t.descendants(body)? {
        if t.is(n, Some(W), "bookmarkStart")? {
            if let Some(nm) = t.attribute(n, Some(W), "name")? {
                names.insert(nm.to_ascii_lowercase());
            }
            if let Some(id) = t.attribute(n, Some(W), "id")?
                && let Ok(v) = id.parse::<u64>()
            {
                max_id = max_id.max(v);
            }
        }
    }
    Ok((names, max_id))
}

fn collect_candidates(
    t: &Tree,
    body: NodeId,
    styles: &Styles,
    list_contexts: &HashMap<NodeId, ComputedList>,
    toc_paras: &HashSet<NodeId>,
) -> Result<Vec<TocCandidate>, Error> {
    let mut out = vec![];
    // Walk top-level paragraphs (and paragraphs in block content controls),
    // skipping tables/text boxes? Headings and captions in body (and sdt) are
    // standard TOC targets.
    let mut stack: Vec<NodeId> = t.elements(body)?.collect();
    stack.reverse();
    while let Some(n) = stack.pop() {
        let Some(name) = t.name(n)? else { continue };
        if name.namespace == Some(MC) && name.local == "Fallback" {
            continue;
        }
        if name.namespace != Some(W) {
            continue;
        }
        match name.local {
            "txbxContent" | "del" | "moveFrom" => continue,
            "p" => {
                if toc_paras.contains(&n) {
                    continue;
                }
                // Skip paragraphs whose mark is deleted under accepted revisions.
                if para_mark_deleted(t, n)? {
                    continue;
                }
                let ppr = t.child(n, Some(W), "pPr")?;
                let style_id = match ppr {
                    Some(pr) => child_val(t, pr, "pStyle")?,
                    None => None,
                };
                let style = styles.paragraph_style(style_id.as_deref());
                let direct_outline = match ppr {
                    Some(pr) => child_val(t, pr, "outlineLvl")?
                        .and_then(|v| v.parse::<u8>().ok())
                        .filter(|&l| l < 9)
                        .map(|l| l + 1),
                    None => None,
                };
                let outline_level = direct_outline.or_else(|| style.and_then(|s| s.outline_level));
                let (text, seq_ids, existing_toc_bookmark) = read_para_for_toc(t, n)?;
                let list_prefix = list_contexts
                    .get(&n)
                    .filter(|cl| !cl.is_bullet_or_none)
                    .map(|cl| cl.text.clone());
                out.push(TocCandidate {
                    node: n,
                    style_id: style_id.or_else(|| style.map(|s| s.id.clone())),
                    outline_level,
                    list_prefix,
                    text,
                    seq_ids,
                    existing_toc_bookmark,
                });
                continue;
            }
            "sdt" | "sdtContent" | "tbl" | "tr" | "tc" => {
                let kids: Vec<NodeId> = t.elements(n)?.collect();
                for k in kids.into_iter().rev() {
                    stack.push(k);
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

fn para_mark_deleted(t: &Tree, p: NodeId) -> Result<bool, Error> {
    let Some(ppr) = t.child(p, Some(W), "pPr")? else {
        return Ok(false);
    };
    let Some(rpr) = t.child(ppr, Some(W), "rPr")? else {
        return Ok(false);
    };
    Ok(t.child(rpr, Some(W), "del")?.is_some() || t.child(rpr, Some(W), "moveFrom")?.is_some())
}

fn child_val(t: &Tree, parent: NodeId, local: &str) -> Result<Option<String>, Error> {
    let Some(c) = t.child(parent, Some(W), local)? else {
        return Ok(None);
    };
    Ok(t.attribute(c, Some(W), "val")?.map(|v| v.into_owned()))
}

/// Reads visible text (after SEQ updates), any `SEQ` identifiers, and any
/// existing `_Toc` bookmark name from a paragraph.
fn read_para_for_toc(t: &Tree, p: NodeId) -> Result<(String, Vec<String>, Option<String>), Error> {
    let mut text = String::new();
    let mut seq_ids = vec![];
    let mut toc_bm = None;
    let mut field_depth: usize = 0;
    let mut in_code: Vec<bool> = vec![];
    let mut cur_code = String::new();

    let mut stack: Vec<NodeId> = t.elements(p)?.collect();
    stack.reverse();
    while let Some(n) = stack.pop() {
        let Some(name) = t.name(n)? else { continue };
        if name.namespace == Some(MC) && name.local == "Fallback" {
            continue;
        }
        if name.namespace != Some(W) {
            continue;
        }
        match name.local {
            "pPr" | "rPr" | "txbxContent" | "del" | "moveFrom" | "delInstrText" => continue,
            "bookmarkStart" => {
                if toc_bm.is_none()
                    && let Some(nm) = t.attribute(n, Some(W), "name")?
                    && nm.starts_with("_Toc")
                {
                    toc_bm = Some(nm.into_owned());
                }
                continue;
            }
            "fldSimple" => {
                if let Some(instr) = t.attribute(n, Some(W), "instr")? {
                    let w = words(&instr);
                    if w.first().is_some_and(|k| k.eq_ignore_ascii_case("SEQ"))
                        && let Some(id) = w.get(1)
                    {
                        seq_ids.push(id.to_ascii_lowercase());
                    }
                }
                let kids: Vec<NodeId> = t.elements(n)?.collect();
                for k in kids.into_iter().rev() {
                    stack.push(k);
                }
                continue;
            }
            "fldChar" => {
                match t.attribute(n, Some(W), "fldCharType")?.as_deref() {
                    Some("begin") => {
                        field_depth += 1;
                        in_code.push(true);
                        if field_depth == 1 {
                            cur_code.clear();
                        }
                    }
                    Some("separate") => {
                        if let Some(last) = in_code.last_mut() {
                            *last = false;
                        }
                    }
                    Some("end") => {
                        if field_depth == 1 {
                            let w = words(&cur_code);
                            if w.first().is_some_and(|k| k.eq_ignore_ascii_case("SEQ"))
                                && let Some(id) = w.get(1)
                            {
                                seq_ids.push(id.to_ascii_lowercase());
                            }
                            cur_code.clear();
                        }
                        field_depth = field_depth.saturating_sub(1);
                        in_code.pop();
                    }
                    _ => {}
                }
                continue;
            }
            "instrText" => {
                if field_depth == 1 && in_code.last() == Some(&true) {
                    cur_code.push_str(&t.text_content(n)?);
                }
                continue;
            }
            "t" => {
                if !in_code.contains(&true) {
                    text.push_str(&t.text_content(n)?);
                }
                continue;
            }
            "tab" => {
                if !in_code.contains(&true) {
                    text.push('\t');
                }
                continue;
            }
            "noBreakHyphen" => {
                if !in_code.contains(&true) {
                    text.push('\u{2011}');
                }
                continue;
            }
            _ => {
                let kids: Vec<NodeId> = t.elements(n)?.collect();
                for k in kids.into_iter().rev() {
                    stack.push(k);
                }
            }
        }
    }
    Ok((text, seq_ids, toc_bm))
}

/// Parses existing TOC entries, cached `PAGEREF` page numbers, and tab stop
/// position from the paragraphs of a `TOC` field.
#[allow(clippy::type_complexity)]
fn read_existing_toc(
    t: &Tree,
    toc: &TocField,
) -> Result<
    (
        Vec<ExistingEntry>,
        HashMap<String, String>,
        HashMap<String, String>,
        Option<i64>,
    ),
    Error,
> {
    let mut entries = vec![];
    let mut by_anchor = HashMap::new();
    let mut by_text = HashMap::new();
    let mut tab_pos: Option<i64> = None;

    for &p in &toc.paragraphs {
        let mut level: u8 = 1;
        if let Some(ppr) = t.child(p, Some(W), "pPr")? {
            if let Some(ps) = child_val(t, ppr, "pStyle")? {
                let lower = ps.to_ascii_lowercase();
                if let Some(rest) = lower.strip_prefix("toc")
                    && let Ok(n @ 1..=9) = rest.trim().parse::<u8>()
                {
                    level = n;
                }
            }
            if tab_pos.is_none()
                && let Some(tabs) = t.child(ppr, Some(W), "tabs")?
            {
                for tab in t.elements(tabs)? {
                    if t.is(tab, Some(W), "tab")?
                        && t.attribute(tab, Some(W), "val")?.as_deref() == Some("right")
                        && let Some(pos) = t.attribute(tab, Some(W), "pos")?
                        && let Ok(v) = pos.parse::<i64>()
                    {
                        tab_pos = Some(v);
                        break;
                    }
                }
            }
        }

        // Walk runs of this paragraph after `sep_mark` (for `start_p`) and
        // before `end_mark` (for `end_p`), handling markers that share a run.
        let mut past_sep = p != toc.start_p || toc.sep_mark.is_none();
        let mut hit_end = false;
        let mut entry_text = String::new();
        let mut anchor: Option<String> = None;
        let mut page: Option<String> = None;
        let mut in_pageref = false;
        let mut pageref_in_result = false;
        let mut pageref_code = String::new();
        let mut pageref_text = String::new();

        let children: Vec<NodeId> = t.elements(p)?.collect();
        for child in children {
            if hit_end {
                break;
            }
            if t.is(child, Some(W), "hyperlink")?
                && past_sep
                && anchor.is_none()
                && let Some(a) = t.attribute(child, Some(W), "anchor")?
            {
                anchor = Some(a.into_owned());
            }
            // Walk inside `child` (run or hyperlink).
            let mut stack = vec![child];
            while let Some(n) = stack.pop() {
                if Some(n) == toc.sep_mark {
                    past_sep = true;
                    continue;
                }
                if n == toc.end_mark && p == toc.end_p {
                    hit_end = true;
                    break;
                }
                let Some(name) = t.name(n)? else { continue };
                if name.namespace != Some(W) {
                    continue;
                }
                match name.local {
                    "pPr" | "rPr" | "del" | "moveFrom" => continue,
                    "fldChar" => {
                        if !past_sep {
                            continue;
                        }
                        match t.attribute(n, Some(W), "fldCharType")?.as_deref() {
                            Some("begin") => {
                                in_pageref = true;
                                pageref_in_result = false;
                                pageref_code.clear();
                                pageref_text.clear();
                            }
                            Some("separate") => {
                                if in_pageref {
                                    pageref_in_result = true;
                                }
                            }
                            Some("end") if in_pageref => {
                                let w = words(&pageref_code);
                                if w.first().is_some_and(|k| k.eq_ignore_ascii_case("PAGEREF")) {
                                    if anchor.is_none()
                                        && let Some(a) = w.get(1)
                                    {
                                        anchor = Some(a.clone());
                                    }
                                    if !pageref_text.trim().is_empty() {
                                        page = Some(pageref_text.trim().to_string());
                                    }
                                }
                                in_pageref = false;
                                pageref_in_result = false;
                            }
                            _ => {}
                        }
                        continue;
                    }
                    "instrText" => {
                        if past_sep && in_pageref && !pageref_in_result {
                            pageref_code.push_str(&t.text_content(n)?);
                        }
                        continue;
                    }
                    "t" => {
                        if !past_sep {
                            continue;
                        }
                        let s = t.text_content(n)?;
                        if in_pageref {
                            if pageref_in_result {
                                pageref_text.push_str(&s);
                            }
                        } else {
                            entry_text.push_str(&s);
                        }
                        continue;
                    }
                    "tab" => {
                        if past_sep && !in_pageref {
                            entry_text.push('\t');
                        }
                        continue;
                    }
                    "noBreakHyphen" => {
                        if past_sep && !in_pageref {
                            entry_text.push('\u{2011}');
                        }
                        continue;
                    }
                    _ => {
                        let kids: Vec<NodeId> = t.elements(n)?.collect();
                        for k in kids.into_iter().rev() {
                            stack.push(k);
                        }
                    }
                }
            }
        }

        // Strip trailing tab before the PAGEREF field.
        let cleaned = entry_text.trim_end_matches('\t').to_string();
        if cleaned.is_empty() && anchor.is_none() && page.is_none() {
            continue;
        }
        if let Some(pg) = &page {
            if let Some(a) = &anchor {
                by_anchor.insert(a.to_ascii_lowercase(), pg.clone());
            }
            by_text.insert(cleaned.clone(), pg.clone());
        }
        entries.push(ExistingEntry {
            level,
            text: cleaned,
            anchor,
            page,
        });
    }

    Ok((entries, by_anchor, by_text, tab_pos))
}

fn insert_toc_bookmark(t: &mut Tree, para: NodeId, id: u64, name: &str) -> Result<(), Error> {
    let start = t.parse_fragment(
        &format!("<w:bookmarkStart w:id=\"{id}\" w:name=\"{}\"/>", attr(name)),
        &[("w", W)],
    )?[0];
    let end = t.parse_fragment(&format!("<w:bookmarkEnd w:id=\"{id}\"/>"), &[("w", W)])?[0];
    if let Some(ppr) = t.child(para, Some(W), "pPr")? {
        t.insert_after(ppr, start)?;
    } else {
        let first = t.elements(para)?.next();
        if let Some(first) = first {
            t.insert_before(first, start)?;
        } else {
            t.append(para, start)?;
        }
    }
    t.append(para, end)?;
    Ok(())
}

fn entry_runs_xml(e: &NewEntry, spec: &TocSpec) -> String {
    let mut inner = String::new();
    if let Some(lp) = &e.list_prefix
        && !lp.is_empty()
    {
        inner.push_str(&format!("<w:r>{}</w:r><w:r><w:tab/></w:r>", run_text(lp)));
    }
    inner.push_str(&format!("<w:r>{}</w:r>", run_text(&e.text)));
    if spec.show_page(e.level) {
        inner.push_str("<w:r><w:tab/></w:r>");
        inner.push_str("<w:r><w:fldChar w:fldCharType=\"begin\"/></w:r>");
        inner.push_str(&format!(
            "<w:r><w:instrText xml:space=\"preserve\"> PAGEREF {} \\h </w:instrText></w:r>",
            attr(&e.anchor)
        ));
        inner.push_str("<w:r><w:fldChar w:fldCharType=\"separate\"/></w:r>");
        inner.push_str(&format!("<w:r>{}</w:r>", run_text(&e.page)));
        inner.push_str("<w:r><w:fldChar w:fldCharType=\"end\"/></w:r>");
    }
    if spec.hyperlinks {
        format!(
            "<w:hyperlink w:anchor=\"{}\" w:history=\"1\">{inner}</w:hyperlink>",
            attr(&e.anchor)
        )
    } else {
        inner
    }
}

fn entry_ppr_xml(style_id: &str, tab_pos: i64) -> String {
    format!(
        "<w:pPr><w:pStyle w:val=\"{}\"/><w:tabs><w:tab w:val=\"right\" w:leader=\"dot\" w:pos=\"{tab_pos}\"/></w:tabs></w:pPr>",
        attr(style_id)
    )
}

/// Splits a run right after `mark` so any following children move into a new
/// sibling run, returning the run that still holds `mark`.
fn split_after_sep(t: &mut Tree, mark: NodeId) -> Result<Option<NodeId>, Error> {
    let Some(run) = t.parent(mark)? else {
        return Ok(None);
    };
    let kids: Vec<NodeId> = t.elements(run)?.collect();
    let Some(at) = kids.iter().position(|&k| k == mark) else {
        return Ok(Some(run));
    };
    if at + 1 >= kids.len() {
        return Ok(Some(run));
    }
    let tail = t.parse_fragment("<w:r/>", &[("w", W)])?[0];
    if let Some(rpr) = t.child(run, Some(W), "rPr")? {
        let copy = super::fields::copy_element(t, rpr)?;
        t.append(tail, copy)?;
    }
    for &k in &kids[at + 1..] {
        t.detach(k)?;
    }
    for &k in &kids[at + 1..] {
        t.append(tail, k)?;
    }
    t.insert_after(run, tail)?;
    Ok(Some(run))
}

fn rebuild_toc_field(
    t: &mut Tree,
    toc: &TocField,
    entries: &[NewEntry],
    tab_pos: i64,
) -> Result<(), Error> {
    let _ = (&toc.code, toc.container, toc.sep_run);

    // Split runs when `separate` or `end` shares a `<w:r>` with other field
    // content (including each other). Split after `separate` first so `end`
    // moves into a following run, then split before `end`.
    let existing_sep_run = match toc.sep_mark {
        Some(mark) => split_after_sep(t, mark)?,
        None => None,
    };
    let end_run = super::fields::split_at_end(t, toc.end_mark)?.unwrap_or(toc.end_run);

    // Ensure a separator run exists in `start_p`.
    let sep_run = match existing_sep_run {
        Some(r) => r,
        None => {
            let sep = t.parse_fragment(
                "<w:r><w:fldChar w:fldCharType=\"separate\"/></w:r>",
                &[("w", W)],
            )?[0];
            if toc.start_p == toc.end_p {
                t.insert_before(end_run, sep)?;
            } else {
                t.append(toc.start_p, sep)?;
            }
            sep
        }
    };

    // 1. Detach old result nodes in `start_p` after `sep_run` (stopping
    //    before `end_run` if `start_p == end_p`).
    let start_kids: Vec<NodeId> = t.elements(toc.start_p)?.collect();
    let sep_pos = start_kids
        .iter()
        .position(|&k| k == sep_run)
        .unwrap_or(start_kids.len());
    let mut after_end_in_start: Vec<NodeId> = vec![];
    if toc.start_p == toc.end_p {
        let end_pos = start_kids
            .iter()
            .position(|&k| k == end_run)
            .unwrap_or(start_kids.len());
        if sep_pos < end_pos {
            for &k in &start_kids[sep_pos + 1..end_pos] {
                t.detach(k)?;
            }
        }
        if entries.len() > 1 && end_pos < start_kids.len() {
            // Move `end_run` and any trailing nodes into a closing paragraph.
            for &k in &start_kids[end_pos..] {
                t.detach(k)?;
                after_end_in_start.push(k);
            }
        }
    } else {
        if sep_pos < start_kids.len() {
            for &k in &start_kids[sep_pos + 1..] {
                t.detach(k)?;
            }
        }
        // Detach all middle paragraphs between `start_p` and `end_p`.
        for &mid in &toc.paragraphs[1..toc.paragraphs.len() - 1] {
            t.detach(mid)?;
        }
        // In `end_p`, detach everything before `end_run` (keeping `pPr` and
        // `end_run` and anything after `end_run`).
        let end_kids: Vec<NodeId> = t.elements(toc.end_p)?.collect();
        let end_pos = end_kids
            .iter()
            .position(|&k| k == end_run)
            .unwrap_or(end_kids.len());
        for &k in &end_kids[..end_pos] {
            if !t.is(k, Some(W), "pPr")? {
                t.detach(k)?;
            }
        }
    }

    if entries.is_empty() {
        return Ok(());
    }

    // 2. Write first entry into `start_p` right after `sep_run`, and update
    //    `start_p`'s style/tabs if it has no `pPr` yet.
    if let Some(ppr) = t.child(toc.start_p, Some(W), "pPr")? {
        if let Some(ps) = t.child(ppr, Some(W), "pStyle")? {
            t.set_attribute(ps, Some(W), "w:val", &entries[0].style_id)?;
        } else {
            let ps = t.parse_fragment(
                &format!("<w:pStyle w:val=\"{}\"/>", attr(&entries[0].style_id)),
                &[("w", W)],
            )?[0];
            let first = t.elements(ppr)?.next();
            if let Some(first) = first {
                t.insert_before(first, ps)?;
            } else {
                t.append(ppr, ps)?;
            }
        }
    } else {
        let ppr = t.parse_fragment(&entry_ppr_xml(&entries[0].style_id, tab_pos), &[("w", W)])?[0];
        let first = t.elements(toc.start_p)?.next();
        if let Some(first) = first {
            t.insert_before(first, ppr)?;
        } else {
            t.append(toc.start_p, ppr)?;
        }
    }

    let first_nodes = t.parse_fragment(&entry_runs_xml(&entries[0], &toc.spec), &[("w", W)])?;
    let mut at = sep_run;
    for n in first_nodes {
        t.insert_after(at, n)?;
        at = n;
    }

    // 3. Insert paragraphs for entries 1..N after `start_p`.
    let mut prev_p = toc.start_p;
    for e in &entries[1..] {
        let p_xml = format!(
            "<w:p>{}{}</w:p>",
            entry_ppr_xml(&e.style_id, tab_pos),
            entry_runs_xml(e, &toc.spec)
        );
        let p = t.parse_fragment(&p_xml, &[("w", W)])?[0];
        t.insert_after(prev_p, p)?;
        prev_p = p;
    }

    // 4. If `start_p == end_p` and we moved `end_run` out, create a closing
    //    paragraph after the last entry.
    if !after_end_in_start.is_empty() {
        let close_p = t.parse_fragment("<w:p/>", &[("w", W)])?[0];
        for k in after_end_in_start {
            t.append(close_p, k)?;
        }
        t.insert_after(prev_p, close_p)?;
    }

    Ok(())
}
