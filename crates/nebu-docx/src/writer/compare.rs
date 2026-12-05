//! Document comparison: produces a copy of `new` with every difference
//! from `old` recorded as tracked changes by one author.
//!
//! Untouched blocks of `new` keep their exact XML bytes, and untouched zip
//! entries keep their exact records. When `old` and `new` have identical
//! accepted content and formatting, zero edits are made so the output is
//! `new` byte for byte.
//!
//! If either input carries pending revisions, they are accepted on a working
//! copy before comparison so that settling the result always satisfies:
//! - `settle(diff, accept = true)` matches `Accepted(new)`
//! - `settle(diff, accept = false)` matches `Accepted(old)`

use std::collections::HashMap;
use std::ops::Range;

use crate::xml::chars::check_chars;
use crate::xml::{NodeId, NodeKind, Tree, XML_NS};
use crate::{Document, Error, ns};

use super::Track;
use super::ids::{self, Ids};
use super::place;
use super::revise;
use super::xml::PPR_ORDER;

const W: &str = ns::W;
const W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
const M_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";
const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// Options for [`compare`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareOptions {
    /// Author and date stamped on every emitted revision record.
    pub track: Track,
}

impl Default for CompareOptions {
    fn default() -> Self {
        Self {
            track: Track::now("tabellion"),
        }
    }
}

/// Summary of differences recorded by [`compare`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct CompareReport {
    /// Top-level body blocks identical in both documents (kept byte-for-byte).
    pub blocks_unchanged: usize,
    /// Top-level body blocks modified in place (word diff, table diff, or formatting change).
    pub blocks_changed: usize,
    /// Top-level body blocks present only in `new`.
    pub blocks_inserted: usize,
    /// Top-level body blocks present only in `old`.
    pub blocks_deleted: usize,
    /// Formatting-only property changes (`pPrChange` and `rPrChange`) recorded.
    pub format_changes: usize,
}

/// Compares `old` and `new` and returns a copy of `new` with all differences
/// marked as tracked changes by `opts.track`.
pub fn compare(
    old: &Document,
    new: &Document,
    opts: &CompareOptions,
) -> Result<(Document, CompareReport), Error> {
    check_chars(&opts.track.author)
        .map_err(|e| Error::Invalid(format!("cannot use tracking author: {e}")))?;
    check_chars(&opts.track.date)
        .map_err(|e| Error::Invalid(format!("cannot use tracking date: {e}")))?;

    let mut old_doc = Document::from_bytes(old.to_bytes()?)?;
    let mut out_doc = Document::from_bytes(new.to_bytes()?)?;

    // Settle any pending revisions on working copies so that
    // settle(diff, true) == Accepted(new) and settle(diff, false) == Accepted(old).
    // Only call settle when pending revisions actually exist, so an untouched
    // `new` keeps its exact bytes when identical to `old`.
    if has_pending_revisions(&mut old_doc)? {
        revise::settle(&mut old_doc, true, None)?;
    }
    if has_pending_revisions(&mut out_doc)? {
        revise::settle(&mut out_doc, true, None)?;
    }

    let old_main = old_doc.main_part().to_string();
    let new_main = out_doc.main_part().to_string();

    // Collect existing IDs across all stories of `out_doc` so every emitted
    // revision id is unique across the package.
    let stories = place::stories(&mut out_doc)?;
    let story_parts: Vec<String> = stories.iter().map(|(p, _)| p.clone()).collect();
    for p in &story_parts {
        let _ = out_doc.xml(p)?;
    }
    let mut ids = Ids::collect(&out_doc, &story_parts, ids::seed(&out_doc))?;

    // Collect relationship targets in `new` so cross-document imports never
    // leave dangling relationship references.
    let new_rels: HashMap<String, String> = out_doc
        .relationships(&new_main)?
        .into_iter()
        .map(|r| (r.id, r.target))
        .collect();
    let old_rels: HashMap<String, String> = old_doc
        .relationships(&old_main)?
        .into_iter()
        .map(|r| (r.id, r.target))
        .collect();

    let old_tree = old_doc.xml(&old_main)?;
    let old_body = old_tree
        .child(old_tree.root_element(), Some(W), "body")?
        .ok_or_else(|| Error::NotWord("old document has no w:body".into()))?;

    let new_tree = out_doc.xml(&new_main)?;
    let new_body = new_tree
        .child(new_tree.root_element(), Some(W), "body")?
        .ok_or_else(|| Error::NotWord("new document has no w:body".into()))?;

    let mut report = CompareReport::default();
    let mut ctx = Ctx {
        old_tree,
        new_tree,
        track: &opts.track,
        ids: &mut ids,
        old_rels: &old_rels,
        new_rels: &new_rels,
        format_changes: 0,
    };

    let stats = ctx.diff_block_container(old_body, new_body, true)?;
    report.blocks_unchanged = stats.unchanged;
    report.blocks_changed = stats.changed;
    report.blocks_inserted = stats.inserted;
    report.blocks_deleted = stats.deleted;
    report.format_changes = ctx.format_changes;

    Ok((out_doc, report))
}

/// Checks whether a document has any pending text/mark revisions in any story.
fn has_pending_revisions(doc: &mut Document) -> Result<bool, Error> {
    let stories = place::stories(doc)?;
    for (part, _) in &stories {
        let tree = doc.xml(part)?;
        for n in tree.descendants(tree.root_element())? {
            if let Some(name) = tree.name(n)?
                && name.namespace == Some(W)
                && matches!(
                    name.local,
                    "ins" | "del" | "moveFrom" | "moveTo" | "cellIns" | "cellDel" | "cellMerge"
                )
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

// ---------------------------------------------------------------------------
// Myers diff with common-prefix/suffix trimming and bounded fallback
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiffOp {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Hunk {
    Equal(usize, usize),
    Change {
        old: Range<usize>,
        new: Range<usize>,
    },
}

/// Computes a minimal edit script between `old` and `new`.
///
/// Trims common prefix and suffix in O(min(N, M)), then runs Myers' O((N+M)*D)
/// algorithm up to `MAX_D`. For huge edit distances (> `MAX_D`), uses unique-item
/// Patience anchoring to split the problem, keeping memory and time bounded.
fn diff_slices<T: Eq + std::hash::Hash>(old: &[T], new: &[T]) -> Vec<DiffOp> {
    let mut ops = Vec::with_capacity(old.len().max(new.len()));
    diff_range(old, 0..old.len(), new, 0..new.len(), &mut ops);
    ops
}

fn diff_range<T: Eq + std::hash::Hash>(
    old: &[T],
    old_r: Range<usize>,
    new: &[T],
    new_r: Range<usize>,
    out: &mut Vec<DiffOp>,
) {
    let mut os = old_r.start;
    let mut oe = old_r.end;
    let mut ns = new_r.start;
    let mut ne = new_r.end;

    // Trim common prefix.
    while os < oe && ns < ne && old[os] == new[ns] {
        out.push(DiffOp::Equal(os, ns));
        os += 1;
        ns += 1;
    }

    // Trim common suffix.
    let mut suffix = 0usize;
    while os < oe && ns < ne && old[oe - 1] == new[ne - 1] {
        oe -= 1;
        ne -= 1;
        suffix += 1;
    }

    let n = oe - os;
    let m = ne - ns;

    if n == 0 {
        for j in ns..ne {
            out.push(DiffOp::Insert(j));
        }
    } else if m == 0 {
        for i in os..oe {
            out.push(DiffOp::Delete(i));
        }
    } else {
        const MAX_D: usize = 2048;
        if let Some(mid) = myers_diff(&old[os..oe], &new[ns..ne], MAX_D) {
            for op in mid {
                match op {
                    DiffOp::Equal(i, j) => out.push(DiffOp::Equal(os + i, ns + j)),
                    DiffOp::Delete(i) => out.push(DiffOp::Delete(os + i)),
                    DiffOp::Insert(j) => out.push(DiffOp::Insert(ns + j)),
                }
            }
        } else {
            // Large edit distance fallback: Patience unique-element anchors.
            let anchors = unique_anchors(&old[os..oe], &new[ns..ne]);
            if anchors.is_empty() {
                for i in os..oe {
                    out.push(DiffOp::Delete(i));
                }
                for j in ns..ne {
                    out.push(DiffOp::Insert(j));
                }
            } else {
                let mut cur_o = os;
                let mut cur_n = ns;
                for (ao, an) in anchors {
                    let ao = os + ao;
                    let an = ns + an;
                    diff_range(old, cur_o..ao, new, cur_n..an, out);
                    out.push(DiffOp::Equal(ao, an));
                    cur_o = ao + 1;
                    cur_n = an + 1;
                }
                diff_range(old, cur_o..oe, new, cur_n..ne, out);
            }
        }
    }

    for k in 0..suffix {
        out.push(DiffOp::Equal(oe + k, ne + k));
    }
}

/// Standard Myers shortest-edit-script algorithm, returning `None` if the
/// edit distance exceeds `max_d`.
fn myers_diff<T: Eq>(old: &[T], new: &[T], max_d: usize) -> Option<Vec<DiffOp>> {
    let n = old.len();
    let m = new.len();
    let limit = (n + m).min(max_d);
    let offset = limit as isize;
    let size = 2 * limit + 1;
    let mut v = vec![0usize; size];
    let mut trace: Vec<Vec<usize>> = Vec::new();

    'outer: for d in 0..=limit {
        let di = d as isize;
        let mut k = -di;
        while k <= di {
            let idx = (k + offset) as usize;
            let mut x = if k == -di || (k != di && v[idx - 1] < v[idx + 1]) {
                v[idx + 1]
            } else {
                v[idx - 1] + 1
            };
            let mut y = (x as isize - k) as usize;
            while x < n && y < m && old[x] == new[y] {
                x += 1;
                y += 1;
            }
            v[idx] = x;
            if x >= n && y >= m {
                trace.push(v);
                break 'outer;
            }
            k += 2;
        }
        if d == limit {
            return None;
        }
        trace.push(v.clone());
    }

    // Backtrack from (n, m) through `trace`.
    let mut ops = Vec::with_capacity(n + m);
    let mut x = n;
    let mut y = m;
    for d in (1..trace.len()).rev() {
        let prev = &trace[d - 1];
        let k = x as isize - y as isize;
        let di = d as isize;
        let idx = (k + offset) as usize;
        let prev_k = if k == -di || (k != di && prev[idx - 1] < prev[idx + 1]) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = prev[(prev_k + offset) as usize];
        let prev_y = (prev_x as isize - prev_k) as usize;

        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            ops.push(DiffOp::Equal(x, y));
        }
        if x == prev_x {
            y -= 1;
            ops.push(DiffOp::Insert(y));
        } else {
            x -= 1;
            ops.push(DiffOp::Delete(x));
        }
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        ops.push(DiffOp::Equal(x, y));
    }
    ops.reverse();
    Some(ops)
}

/// Finds a longest increasing subsequence of elements unique in both slices.
fn unique_anchors<T: Eq + std::hash::Hash>(old: &[T], new: &[T]) -> Vec<(usize, usize)> {
    let mut old_pos: HashMap<&T, Option<usize>> = HashMap::new();
    for (i, item) in old.iter().enumerate() {
        old_pos
            .entry(item)
            .and_modify(|e| *e = None)
            .or_insert(Some(i));
    }
    let mut new_pos: HashMap<&T, Option<usize>> = HashMap::new();
    for (j, item) in new.iter().enumerate() {
        new_pos
            .entry(item)
            .and_modify(|e| *e = None)
            .or_insert(Some(j));
    }
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for (i, item) in old.iter().enumerate() {
        if let Some(Some(_)) = old_pos.get(item)
            && let Some(Some(j)) = new_pos.get(item)
        {
            pairs.push((i, *j));
        }
    }
    if pairs.is_empty() {
        return pairs;
    }
    // Patience LIS on `j` values.
    let mut tails: Vec<usize> = Vec::new();
    let mut tail_idx: Vec<usize> = Vec::new();
    let mut prev = vec![usize::MAX; pairs.len()];
    for (idx, &(_, j)) in pairs.iter().enumerate() {
        let pos = tails.partition_point(|&v| v < j);
        if pos == tails.len() {
            tails.push(j);
            tail_idx.push(idx);
        } else {
            tails[pos] = j;
            tail_idx[pos] = idx;
        }
        if pos > 0 {
            prev[idx] = tail_idx[pos - 1];
        }
    }
    let mut lis = Vec::with_capacity(tails.len());
    let mut cur = *tail_idx.last().unwrap();
    while cur != usize::MAX {
        lis.push(pairs[cur]);
        cur = prev[cur];
    }
    lis.reverse();
    lis
}

/// Groups a sequence of [`DiffOp`]s into `Equal` items and `Change` hunks.
///
/// Empty sides of a `Change` hunk carry the exact insertion point (`pos..pos`)
/// in that sequence, rather than `0..0`, so pure deletions know which `new`
/// element they precede.
fn group_hunks(ops: &[DiffOp]) -> Vec<Hunk> {
    let mut hunks = Vec::new();
    let mut i = 0;
    let mut cur_o = 0usize;
    let mut cur_n = 0usize;
    while i < ops.len() {
        match ops[i] {
            DiffOp::Equal(oi, nj) => {
                hunks.push(Hunk::Equal(oi, nj));
                cur_o = oi + 1;
                cur_n = nj + 1;
                i += 1;
            }
            DiffOp::Delete(_) | DiffOp::Insert(_) => {
                let o_start = cur_o;
                let n_start = cur_n;
                while i < ops.len() {
                    match ops[i] {
                        DiffOp::Delete(oi) => {
                            cur_o = oi + 1;
                            i += 1;
                        }
                        DiffOp::Insert(nj) => {
                            cur_n = nj + 1;
                            i += 1;
                        }
                        DiffOp::Equal(_, _) => break,
                    }
                }
                hunks.push(Hunk::Change {
                    old: o_start..cur_o,
                    new: n_start..cur_n,
                });
            }
        }
    }
    hunks
}

// ---------------------------------------------------------------------------
// Canonical XML / property representation for equality & formatting diffs
// ---------------------------------------------------------------------------

/// Canonical, namespace-resolved XML node used to compare properties and
/// opaque inline elements across two different trees.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CanonNode {
    ns: Option<String>,
    local: String,
    attrs: Vec<(Option<String>, String, String)>,
    children: Vec<CanonChild>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum CanonChild {
    Elem(CanonNode),
    Text(String),
}

fn is_transient_attr(ns: Option<&str>, local: &str) -> bool {
    (ns == Some(W) && local.starts_with("rsid"))
        || (ns == Some(W14) && matches!(local, "paraId" | "textId"))
}

fn canon_element(tree: &Tree, node: NodeId, skip_pr_change: bool) -> Result<CanonNode, Error> {
    let name = tree
        .name(node)?
        .ok_or_else(|| Error::Invalid("expected element node".into()))?;
    let mut attrs: Vec<(Option<String>, String, String)> = tree
        .attributes(node)?
        .into_iter()
        .filter(|a| !is_transient_attr(a.name.namespace, a.name.local))
        .map(|a| {
            (
                a.name.namespace.map(str::to_string),
                a.name.local.to_string(),
                a.value.into_owned(),
            )
        })
        .collect();
    attrs.sort();

    let mut children = Vec::new();
    for c in tree.children(node)? {
        match tree.kind(c)? {
            NodeKind::Element => {
                if let Some(cn) = tree.name(c)?
                    && cn.namespace == Some(W)
                {
                    if skip_pr_change
                        && (cn.local.ends_with("Change")
                            || matches!(cn.local, "ins" | "del" | "moveFrom" | "moveTo"))
                    {
                        continue;
                    }
                    if matches!(
                        cn.local,
                        "bookmarkStart"
                            | "bookmarkEnd"
                            | "commentRangeStart"
                            | "commentRangeEnd"
                            | "proofErr"
                            | "permStart"
                            | "permEnd"
                    ) {
                        continue;
                    }
                }
                children.push(CanonChild::Elem(canon_element(tree, c, skip_pr_change)?));
            }
            NodeKind::Text | NodeKind::CData => {
                if let Some(t) = tree.text(c)?
                    && !t.is_empty()
                {
                    children.push(CanonChild::Text(t.into_owned()));
                }
            }
            _ => {}
        }
    }
    Ok(CanonNode {
        ns: name.namespace.map(str::to_string),
        local: name.local.to_string(),
        attrs,
        children,
    })
}

/// Canonical `CT_PPrBase` children of a paragraph's `w:pPr` (excludes `rPr`,
/// `sectPr`, and `pPrChange`, which cannot live inside `<w:pPrChange><w:pPr>`).
fn canon_ppr_base(tree: &Tree, p: NodeId) -> Result<Vec<CanonNode>, Error> {
    let Some(ppr) = tree.child(p, Some(W), "pPr")? else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for c in tree.elements(ppr)? {
        if let Some(name) = tree.name(c)?
            && name.namespace == Some(W)
            && matches!(name.local, "rPr" | "sectPr" | "pPrChange")
        {
            continue;
        }
        out.push(canon_element(tree, c, true)?);
    }
    Ok(out)
}

fn canon_rpr_children(tree: &Tree, rpr: NodeId) -> Result<Vec<CanonNode>, Error> {
    let mut out = Vec::new();
    for c in tree.elements(rpr)? {
        if let Some(name) = tree.name(c)?
            && name.namespace == Some(W)
            && (name.local == "rPrChange"
                || matches!(name.local, "ins" | "del" | "moveFrom" | "moveTo"))
        {
            continue;
        }
        out.push(canon_element(tree, c, true)?);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Paragraph tokenizer (words, whitespace, punctuation, inline specials, opaque)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum TokenKey {
    Text(String),
    Special(CanonNode),
    Opaque(Vec<CanonNode>),
}

#[derive(Debug, Clone)]
enum TokenPayload {
    Text(String),
    Special {
        node: NodeId,
    },
    /// One or more top-level paragraph children (e.g. a hyperlink, fldSimple,
    /// oMath, or the sequence of `<w:r>`s forming a complex field).
    Opaque {
        nodes: Vec<NodeId>,
    },
}

#[derive(Debug, Clone)]
struct ParaToken {
    key: TokenKey,
    payload: TokenPayload,
    /// Canonical run properties (for `Text` and `Special` tokens).
    rpr: Vec<CanonNode>,
    /// Source `w:rPr` node (in its own tree) if any.
    rpr_node: Option<NodeId>,
}

/// A pass-through marker in `new_p` (bookmark, comment range, proofErr, perm)
/// anchored before `before_token` (or at the end when `before_token == tokens.len()`).
#[derive(Debug, Clone)]
struct MarkerAnchor {
    before_token: usize,
    node: NodeId,
}

fn is_pass_through(tree: &Tree, node: NodeId) -> Result<bool, Error> {
    Ok(tree.name(node)?.is_some_and(|n| {
        n.namespace == Some(W)
            && matches!(
                n.local,
                "bookmarkStart"
                    | "bookmarkEnd"
                    | "commentRangeStart"
                    | "commentRangeEnd"
                    | "proofErr"
                    | "permStart"
                    | "permEnd"
            )
    }))
}

fn is_inline_special(ns: Option<&str>, local: &str) -> bool {
    ns == Some(W)
        && matches!(
            local,
            "tab" | "br" | "cr" | "noBreakHyphen" | "softHyphen" | "ptab"
        )
}

/// Splits text into word, whitespace, and punctuation tokens.
fn tokenize_text(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = s.char_indices().peekable();
    while let Some(&(start, c)) = chars.peek() {
        if c.is_whitespace() {
            let mut end = start + c.len_utf8();
            chars.next();
            while let Some(&(i, nc)) = chars.peek() {
                if nc.is_whitespace() {
                    end = i + nc.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            out.push(s[start..end].to_string());
        } else if c.is_alphanumeric() || c == '_' {
            let mut end = start + c.len_utf8();
            chars.next();
            while let Some(&(i, nc)) = chars.peek() {
                if nc.is_alphanumeric() || nc == '_' {
                    end = i + nc.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            out.push(s[start..end].to_string());
        } else {
            let end = start + c.len_utf8();
            chars.next();
            out.push(s[start..end].to_string());
        }
    }
    out
}

/// Checks whether a `<w:r>` contains a `w:fldChar` and returns the delta to
/// field nesting depth (`+1` for begin, `-1` for end, `0` otherwise) and
/// whether it contains any `fldChar` or `instrText`.
fn run_field_info(tree: &Tree, run: NodeId) -> Result<(isize, bool), Error> {
    let mut delta = 0isize;
    let mut has_field = false;
    for c in tree.elements(run)? {
        if let Some(name) = tree.name(c)?
            && name.namespace == Some(W)
        {
            if name.local == "fldChar" {
                has_field = true;
                match tree.attribute(c, Some(W), "fldCharType")?.as_deref() {
                    Some("begin") => delta += 1,
                    Some("end") => delta -= 1,
                    _ => {}
                }
            } else if name.local == "instrText" || name.local == "delInstrText" {
                has_field = true;
            }
        }
    }
    Ok((delta, has_field))
}

/// Tokenizes a paragraph's inline content into diffable tokens plus anchored
/// pass-through markers. Complex fields (`fldChar begin..end`), hyperlinks,
/// equations, drawings, footnotes, and content controls are kept atomic so
/// diffing never cuts through them.
fn tokenize_paragraph(
    tree: &Tree,
    p: NodeId,
) -> Result<(Vec<ParaToken>, Vec<MarkerAnchor>), Error> {
    let mut tokens = Vec::new();
    let mut markers = Vec::new();
    let kids: Vec<NodeId> = tree.elements(p)?.collect();

    let mut i = 0;
    while i < kids.len() {
        let kid = kids[i];
        if tree.is(kid, Some(W), "pPr")? {
            i += 1;
            continue;
        }
        if is_pass_through(tree, kid)? {
            markers.push(MarkerAnchor {
                before_token: tokens.len(),
                node: kid,
            });
            i += 1;
            continue;
        }
        if tree.is(kid, Some(W), "r")? {
            let (delta, has_field) = run_field_info(tree, kid)?;
            if delta > 0 {
                // Collect entire complex field as one atomic opaque unit.
                let mut depth = delta;
                let mut nodes = vec![kid];
                i += 1;
                while i < kids.len() && depth > 0 {
                    let next = kids[i];
                    if is_pass_through(tree, next)? {
                        markers.push(MarkerAnchor {
                            before_token: tokens.len(),
                            node: next,
                        });
                        i += 1;
                        continue;
                    }
                    if tree.is(next, Some(W), "r")? {
                        let (d, _) = run_field_info(tree, next)?;
                        depth += d;
                    }
                    nodes.push(next);
                    i += 1;
                }
                let mut canon_nodes = Vec::with_capacity(nodes.len());
                for &n in &nodes {
                    canon_nodes.push(canon_element(tree, n, true)?);
                }
                tokens.push(ParaToken {
                    key: TokenKey::Opaque(canon_nodes),
                    payload: TokenPayload::Opaque { nodes },
                    rpr: Vec::new(),
                    rpr_node: None,
                });
                continue;
            }
            if has_field {
                // Stray field run without begin: keep atomic.
                let c = canon_element(tree, kid, true)?;
                tokens.push(ParaToken {
                    key: TokenKey::Opaque(vec![c]),
                    payload: TokenPayload::Opaque { nodes: vec![kid] },
                    rpr: Vec::new(),
                    rpr_node: None,
                });
                i += 1;
                continue;
            }

            // Check if the run has any opaque child (drawing, pict, object,
            // footnoteReference, endnoteReference, sym, commentReference, etc.).
            let rpr_node = tree.child(kid, Some(W), "rPr")?;
            let rpr = match rpr_node {
                Some(r) => canon_rpr_children(tree, r)?,
                None => Vec::new(),
            };
            let run_kids: Vec<NodeId> = tree.elements(kid)?.collect();
            let mut has_opaque = false;
            for &rc in &run_kids {
                if let Some(rn) = tree.name(rc)? {
                    if rn.namespace == Some(W) && (rn.local == "rPr" || rn.local == "t") {
                        continue;
                    }
                    if is_inline_special(rn.namespace, rn.local) {
                        continue;
                    }
                    has_opaque = true;
                    break;
                }
            }
            if has_opaque {
                let c = canon_element(tree, kid, true)?;
                tokens.push(ParaToken {
                    key: TokenKey::Opaque(vec![c]),
                    payload: TokenPayload::Opaque { nodes: vec![kid] },
                    rpr: Vec::new(),
                    rpr_node: None,
                });
                i += 1;
                continue;
            }

            // Plain run: emit word/space/punct tokens for `w:t` and special
            // tokens for `w:tab`/`w:br`/etc.
            for rc in run_kids {
                let Some(rn) = tree.name(rc)? else { continue };
                if rn.namespace == Some(W) && rn.local == "rPr" {
                    continue;
                }
                if rn.namespace == Some(W) && rn.local == "t" {
                    let txt = tree.text_content(rc)?;
                    for word in tokenize_text(&txt) {
                        tokens.push(ParaToken {
                            key: TokenKey::Text(word.clone()),
                            payload: TokenPayload::Text(word),
                            rpr: rpr.clone(),
                            rpr_node,
                        });
                    }
                } else if is_inline_special(rn.namespace, rn.local) {
                    let c = canon_element(tree, rc, true)?;
                    tokens.push(ParaToken {
                        key: TokenKey::Special(c),
                        payload: TokenPayload::Special { node: rc },
                        rpr: rpr.clone(),
                        rpr_node,
                    });
                }
            }
            i += 1;
            continue;
        }

        // Any other inline element (hyperlink, fldSimple, sdt, oMath,
        // oMathPara, AlternateContent, smartTag, etc.): atomic opaque unit.
        let c = canon_element(tree, kid, true)?;
        tokens.push(ParaToken {
            key: TokenKey::Opaque(vec![c]),
            payload: TokenPayload::Opaque { nodes: vec![kid] },
            rpr: Vec::new(),
            rpr_node: None,
        });
        i += 1;
    }

    Ok((tokens, markers))
}

// ---------------------------------------------------------------------------
// Block extraction & signatures
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum BlockKind {
    Paragraph,
    Table,
    Sdt,
    Other,
}

#[derive(Debug, Clone)]
struct BlockInfo {
    node: NodeId,
    kind: BlockKind,
    sig: (BlockKind, String),
}

fn collect_blocks(tree: &Tree, container: NodeId) -> Result<Vec<BlockInfo>, Error> {
    let mut out = Vec::new();
    for c in tree.elements(container)? {
        let Some(name) = tree.name(c)? else { continue };
        if name.namespace != Some(W) {
            continue;
        }
        let kind = match name.local {
            "p" => BlockKind::Paragraph,
            "tbl" => BlockKind::Table,
            "sdt" => BlockKind::Sdt,
            // Structural/property/range markers are not content blocks.
            "sectPr" | "tcPr" | "bookmarkStart" | "bookmarkEnd" | "commentRangeStart"
            | "commentRangeEnd" | "proofErr" | "permStart" | "permEnd" => continue,
            _ => BlockKind::Other,
        };
        let text = block_signature_text(tree, c, kind)?;
        out.push(BlockInfo {
            node: c,
            kind,
            sig: (kind, text),
        });
    }
    Ok(out)
}

/// Extracts a fast text signature for block alignment.
fn block_signature_text(tree: &Tree, node: NodeId, kind: BlockKind) -> Result<String, Error> {
    let mut out = String::new();
    match kind {
        BlockKind::Paragraph => extract_inline_text(tree, node, &mut out)?,
        BlockKind::Table => {
            for tr in tree.elements(node)? {
                if !tree.is(tr, Some(W), "tr")? {
                    continue;
                }
                if !out.is_empty() {
                    out.push('\n');
                }
                let mut first_cell = true;
                for tc in tree.elements(tr)? {
                    if !tree.is(tc, Some(W), "tc")? {
                        continue;
                    }
                    if !first_cell {
                        out.push('\t');
                    }
                    first_cell = false;
                    extract_inline_text(tree, tc, &mut out)?;
                }
            }
        }
        BlockKind::Sdt | BlockKind::Other => {
            extract_inline_text(tree, node, &mut out)?;
        }
    }
    Ok(out)
}

fn extract_inline_text(tree: &Tree, root: NodeId, out: &mut String) -> Result<(), Error> {
    for n in tree.descendants(root)? {
        let Some(name) = tree.name(n)? else { continue };
        if name.namespace == Some(W) {
            match name.local {
                "t" => out.push_str(&tree.text_content(n)?),
                "tab" => out.push('\t'),
                "br" | "cr" => out.push('\n'),
                "noBreakHyphen" => out.push('-'),
                _ => {}
            }
        } else if name.namespace == Some(M_NS) && name.local == "t" {
            out.push_str(&tree.text_content(n)?);
        }
    }
    Ok(())
}

/// Word-overlap similarity in `[0.0, 1.0]` for pairing modified blocks inside
/// a change hunk.
fn text_similarity(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    let wa: Vec<&str> = a.split_whitespace().collect();
    let wb: Vec<&str> = b.split_whitespace().collect();
    if wa.is_empty() && wb.is_empty() {
        return 1.0;
    }
    if wa.is_empty() || wb.is_empty() {
        return 0.0;
    }
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for w in &wa {
        *counts.entry(w).or_insert(0) += 1;
    }
    let mut shared = 0usize;
    for w in &wb {
        if let Some(c) = counts.get_mut(w)
            && *c > 0
        {
            *c -= 1;
            shared += 1;
        }
    }
    (2.0 * shared as f64) / (wa.len() + wb.len()) as f64
}

/// Pairs compatible items `(old_idx, new_idx)` monotonically inside a hunk.
///
/// When both sides have a single item of the same kind, pairs them directly
/// (so a single edited paragraph or table always gets an inline/cell diff).
/// For multi-item hunks, uses dynamic programming over monotonic pairs that
/// meet the similarity threshold.
fn pair_hunk_items<F>(
    old_indices: Range<usize>,
    new_indices: Range<usize>,
    mut compat_score: F,
) -> Vec<(usize, usize)>
where
    F: FnMut(usize, usize) -> Option<f64>,
{
    let n = old_indices.len();
    let m = new_indices.len();
    if n == 0 || m == 0 {
        return Vec::new();
    }
    if n == 1 && m == 1 {
        let oi = old_indices.start;
        let nj = new_indices.start;
        if compat_score(oi, nj).is_some() {
            return vec![(oi, nj)];
        }
        return Vec::new();
    }
    // Limit DP matrix size on huge hunks to keep runtime bounded.
    if n * m > 40_000 {
        // Greedy 1-to-1 pairing in order for huge hunks.
        let mut pairs = Vec::new();
        let mut nj = new_indices.start;
        for oi in old_indices {
            while nj < new_indices.end {
                if let Some(s) = compat_score(oi, nj)
                    && s >= 0.25
                {
                    pairs.push((oi, nj));
                    nj += 1;
                    break;
                }
                nj += 1;
            }
        }
        return pairs;
    }

    const THRESHOLD: f64 = 0.25;
    let mut dp = vec![vec![0.0f64; m + 1]; n + 1];
    let mut take = vec![vec![false; m + 1]; n + 1];

    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let mut best = dp[i + 1][j].max(dp[i][j + 1]);
            if let Some(score) = compat_score(old_indices.start + i, new_indices.start + j)
                && score >= THRESHOLD
            {
                let cand = score + dp[i + 1][j + 1];
                if cand > best + 1e-9 {
                    best = cand;
                    take[i][j] = true;
                }
            }
            dp[i][j] = best;
        }
    }

    let mut pairs = Vec::new();
    let mut i = 0;
    let mut j = 0;
    while i < n && j < m {
        if take[i][j] {
            pairs.push((old_indices.start + i, new_indices.start + j));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    pairs
}

// ---------------------------------------------------------------------------
// Comparison context & operations
// ---------------------------------------------------------------------------

struct BlockStats {
    unchanged: usize,
    changed: usize,
    inserted: usize,
    deleted: usize,
}

struct Ctx<'a> {
    old_tree: &'a Tree,
    new_tree: &'a mut Tree,
    track: &'a Track,
    ids: &'a mut Ids,
    old_rels: &'a HashMap<String, String>,
    new_rels: &'a HashMap<String, String>,
    format_changes: usize,
}

impl Ctx<'_> {
    fn stamp_revision(&mut self, node: NodeId) -> Result<(), Error> {
        self.new_tree
            .set_attribute(node, Some(W), "w:id", &self.ids.revision().to_string())?;
        self.new_tree
            .set_attribute(node, Some(W), "w:author", &self.track.author)?;
        self.new_tree
            .set_attribute(node, Some(W), "w:date", &self.track.date)?;
        Ok(())
    }

    /// Finds where to insert a trailing deleted block in `container` (before
    /// `<w:sectPr>` if `is_body`, otherwise appended at the end).
    fn trailing_anchor(&self, container: NodeId, is_body: bool) -> Result<Option<NodeId>, Error> {
        if is_body {
            self.new_tree.child(container, Some(W), "sectPr")
        } else {
            Ok(None)
        }
    }

    fn insert_at(
        &mut self,
        container: NodeId,
        anchor: Option<NodeId>,
        node: NodeId,
    ) -> Result<(), Error> {
        match anchor {
            Some(a) => self.new_tree.insert_before(a, node),
            None => self.new_tree.append(container, node),
        }
    }

    /// Compares all direct content blocks of `old_container` and `new_container`
    /// (`w:body`, `w:tc`, or `w:sdtContent`).
    fn diff_block_container(
        &mut self,
        old_container: NodeId,
        new_container: NodeId,
        is_body: bool,
    ) -> Result<BlockStats, Error> {
        let old_blocks = collect_blocks(self.old_tree, old_container)?;
        let new_blocks = collect_blocks(self.new_tree, new_container)?;

        let old_sigs: Vec<&(BlockKind, String)> = old_blocks.iter().map(|b| &b.sig).collect();
        let new_sigs: Vec<&(BlockKind, String)> = new_blocks.iter().map(|b| &b.sig).collect();
        let ops = diff_slices(&old_sigs, &new_sigs);
        let hunks = group_hunks(&ops);

        let trailing = self.trailing_anchor(new_container, is_body)?;
        let mut stats = BlockStats {
            unchanged: 0,
            changed: 0,
            inserted: 0,
            deleted: 0,
        };

        for hunk in hunks {
            match hunk {
                Hunk::Equal(oi, nj) => {
                    let ob = &old_blocks[oi];
                    let nb = &new_blocks[nj];
                    if self.diff_aligned_block(ob, nb, new_container)? {
                        stats.changed += 1;
                    } else {
                        stats.unchanged += 1;
                    }
                }
                Hunk::Change { old, new } => {
                    let next_anchor = if new.end < new_blocks.len() {
                        Some(new_blocks[new.end].node)
                    } else {
                        trailing
                    };
                    let pairs = pair_hunk_items(old.clone(), new.clone(), |oi, nj| {
                        let ob = &old_blocks[oi];
                        let nb = &new_blocks[nj];
                        if ob.kind != nb.kind {
                            return None;
                        }
                        match ob.kind {
                            BlockKind::Paragraph | BlockKind::Table => {
                                Some(text_similarity(&ob.sig.1, &nb.sig.1))
                            }
                            BlockKind::Sdt | BlockKind::Other => None,
                        }
                    });

                    let mut cur_o = old.start;
                    let mut cur_n = new.start;
                    for (po, pn) in pairs {
                        // Deleted old blocks before this pair.
                        let anchor = Some(new_blocks[pn].node);
                        while cur_o < po {
                            self.splice_deleted_block(
                                old_blocks[cur_o].node,
                                new_container,
                                anchor,
                            )?;
                            stats.deleted += 1;
                            cur_o += 1;
                        }
                        // Inserted new blocks before this pair.
                        while cur_n < pn {
                            self.mark_inserted(new_blocks[cur_n].node)?;
                            stats.inserted += 1;
                            cur_n += 1;
                        }
                        // Diff the paired block.
                        if self.diff_aligned_block(
                            &old_blocks[po],
                            &new_blocks[pn],
                            new_container,
                        )? {
                            stats.changed += 1;
                        } else {
                            stats.unchanged += 1;
                        }
                        cur_o = po + 1;
                        cur_n = pn + 1;
                    }
                    // Remaining deleted old blocks in the hunk.
                    let rem_anchor = if cur_n < new.end {
                        Some(new_blocks[cur_n].node)
                    } else {
                        next_anchor
                    };
                    while cur_o < old.end {
                        self.splice_deleted_block(
                            old_blocks[cur_o].node,
                            new_container,
                            rem_anchor,
                        )?;
                        stats.deleted += 1;
                        cur_o += 1;
                    }
                    // Remaining inserted new blocks in the hunk.
                    while cur_n < new.end {
                        self.mark_inserted(new_blocks[cur_n].node)?;
                        stats.inserted += 1;
                        cur_n += 1;
                    }
                }
            }
        }

        Ok(stats)
    }

    /// Diffs two aligned blocks of the same kind. Returns `true` if any change
    /// was recorded, `false` if they were completely identical (untouched).
    fn diff_aligned_block(
        &mut self,
        ob: &BlockInfo,
        nb: &BlockInfo,
        container: NodeId,
    ) -> Result<bool, Error> {
        match (ob.kind, nb.kind) {
            (BlockKind::Paragraph, BlockKind::Paragraph) => self.diff_paragraphs(ob.node, nb.node),
            (BlockKind::Table, BlockKind::Table) => self.diff_tables(ob.node, nb.node, container),
            (BlockKind::Sdt, BlockKind::Sdt) => {
                let oc = canon_element(self.old_tree, ob.node, true)?;
                let nc = canon_element(self.new_tree, nb.node, true)?;
                if oc == nc {
                    return Ok(false);
                }
                // Try diffing inner `w:sdtContent` if both have identical `w:sdtPr`.
                let o_pr = self.old_tree.child(ob.node, Some(W), "sdtPr")?;
                let n_pr = self.new_tree.child(nb.node, Some(W), "sdtPr")?;
                let same_pr = match (o_pr, n_pr) {
                    (None, None) => true,
                    (Some(a), Some(b)) => {
                        canon_element(self.old_tree, a, true)?
                            == canon_element(self.new_tree, b, true)?
                    }
                    _ => false,
                };
                if same_pr
                    && let (Some(o_content), Some(n_content)) = (
                        self.old_tree.child(ob.node, Some(W), "sdtContent")?,
                        self.new_tree.child(nb.node, Some(W), "sdtContent")?,
                    )
                {
                    let s = self.diff_block_container(o_content, n_content, false)?;
                    return Ok(s.changed > 0 || s.inserted > 0 || s.deleted > 0);
                }
                self.splice_deleted_block(ob.node, container, Some(nb.node))?;
                self.mark_inserted(nb.node)?;
                Ok(true)
            }
            _ => {
                let oc = canon_element(self.old_tree, ob.node, true)?;
                let nc = canon_element(self.new_tree, nb.node, true)?;
                if oc == nc {
                    return Ok(false);
                }
                self.splice_deleted_block(ob.node, container, Some(nb.node))?;
                self.mark_inserted(nb.node)?;
                Ok(true)
            }
        }
    }

    // -----------------------------------------------------------------------
    // Paragraph diffing (word-level + rPrChange + pPrChange)
    // -----------------------------------------------------------------------

    /// Diffs `old_p` against `new_p` in place. Returns `true` if `new_p` was
    /// modified, `false` if both text and formatting were identical.
    fn diff_paragraphs(&mut self, old_p: NodeId, new_p: NodeId) -> Result<bool, Error> {
        let old_ppr = canon_ppr_base(self.old_tree, old_p)?;
        let new_ppr = canon_ppr_base(self.new_tree, new_p)?;
        let ppr_changed = old_ppr != new_ppr;

        let (old_tokens, _) = tokenize_paragraph(self.old_tree, old_p)?;
        let (new_tokens, markers) = tokenize_paragraph(self.new_tree, new_p)?;

        // Fast check: identical tokens and identical rPr on every token.
        let tokens_identical = old_tokens.len() == new_tokens.len()
            && old_tokens
                .iter()
                .zip(&new_tokens)
                .all(|(a, b)| a.key == b.key && a.rpr == b.rpr);

        if !ppr_changed && tokens_identical {
            return Ok(false);
        }

        if ppr_changed {
            self.record_ppr_change(old_p, new_p)?;
            self.format_changes += 1;
        }

        if tokens_identical {
            // Only `pPr` changed; leave all runs untouched!
            return Ok(true);
        }

        let old_keys: Vec<&TokenKey> = old_tokens.iter().map(|t| &t.key).collect();
        let new_keys: Vec<&TokenKey> = new_tokens.iter().map(|t| &t.key).collect();
        let ops = diff_slices(&old_keys, &new_keys);

        // Detach all non-pPr children of `new_p`; we will re-insert markers
        // and rebuilt runs/revisions cleanly.
        let existing: Vec<NodeId> = self
            .new_tree
            .children(new_p)?
            .filter(|&c| !self.new_tree.is(c, Some(W), "pPr").unwrap_or(false))
            .collect();
        for c in existing {
            self.new_tree.detach(c)?;
        }

        let mut marker_idx = 0usize;

        // Group consecutive operations for clean, minimal XML emission.
        let mut i = 0;
        while i < ops.len() {
            match ops[i] {
                DiffOp::Equal(oi, nj) => {
                    flush_markers_before(self.new_tree, new_p, &markers, &mut marker_idx, nj)?;
                    let ot = &old_tokens[oi];
                    let nt = &new_tokens[nj];
                    match &nt.payload {
                        TokenPayload::Text(_) => {
                            // Coalesce consecutive Equal text tokens with the same
                            // (old_rpr, new_rpr) and no intervening markers.
                            let mut text = String::new();
                            let start_oi = oi;
                            let start_nj = nj;
                            while i < ops.len() {
                                if let DiffOp::Equal(oi2, nj2) = ops[i] {
                                    if nj2 > start_nj
                                        && marker_idx < markers.len()
                                        && markers[marker_idx].before_token <= nj2
                                    {
                                        break;
                                    }
                                    if let TokenPayload::Text(s) = &new_tokens[nj2].payload
                                        && old_tokens[oi2].rpr == old_tokens[start_oi].rpr
                                        && new_tokens[nj2].rpr == new_tokens[start_nj].rpr
                                    {
                                        text.push_str(s);
                                        i += 1;
                                        continue;
                                    }
                                }
                                break;
                            }
                            let run = self.build_equal_text_run(
                                &text,
                                old_tokens[start_oi].rpr_node,
                                new_tokens[start_nj].rpr_node,
                                old_tokens[start_oi].rpr != new_tokens[start_nj].rpr,
                            )?;
                            self.new_tree.append(new_p, run)?;
                        }
                        TokenPayload::Special { node } => {
                            let rpr_changed = ot.rpr != nt.rpr;
                            let run = self.build_equal_special_run(
                                *node,
                                ot.rpr_node,
                                nt.rpr_node,
                                rpr_changed,
                            )?;
                            self.new_tree.append(new_p, run)?;
                            i += 1;
                        }
                        TokenPayload::Opaque { nodes } => {
                            // Keep `new_p`'s exact detached nodes untouched!
                            for &n in nodes {
                                self.new_tree.append(new_p, n)?;
                            }
                            i += 1;
                        }
                    }
                }
                DiffOp::Delete(_) => {
                    // Emit consecutive deletions. Plain text/special deletions
                    // share a single `<w:del>` wrapper; opaque deletions are
                    // emitted individually.
                    let mut del_wrapper: Option<NodeId> = None;
                    while i < ops.len() {
                        let DiffOp::Delete(oi) = ops[i] else {
                            break;
                        };
                        match &old_tokens[oi].payload {
                            TokenPayload::Text(_) => {
                                let mut text = String::new();
                                let start_oi = oi;
                                while i < ops.len() {
                                    if let DiffOp::Delete(oi2) = ops[i]
                                        && let TokenPayload::Text(s) = &old_tokens[oi2].payload
                                        && old_tokens[oi2].rpr == old_tokens[start_oi].rpr
                                    {
                                        text.push_str(s);
                                        i += 1;
                                        continue;
                                    }
                                    break;
                                }
                                let run = self
                                    .build_deleted_text_run(&text, old_tokens[start_oi].rpr_node)?;
                                let del = match del_wrapper {
                                    Some(d) => d,
                                    None => {
                                        let d = self.new_tree.create_element(Some(W), "w:del")?;
                                        self.stamp_revision(d)?;
                                        self.new_tree.append(new_p, d)?;
                                        del_wrapper = Some(d);
                                        d
                                    }
                                };
                                self.new_tree.append(del, run)?;
                            }
                            TokenPayload::Special { node } => {
                                let run =
                                    self.build_deleted_special_run(*node, old_tokens[oi].rpr_node)?;
                                let del = match del_wrapper {
                                    Some(d) => d,
                                    None => {
                                        let d = self.new_tree.create_element(Some(W), "w:del")?;
                                        self.stamp_revision(d)?;
                                        self.new_tree.append(new_p, d)?;
                                        del_wrapper = Some(d);
                                        d
                                    }
                                };
                                self.new_tree.append(del, run)?;
                                i += 1;
                            }
                            TokenPayload::Opaque { nodes } => {
                                del_wrapper = None;
                                self.append_deleted_opaque(new_p, nodes)?;
                                i += 1;
                            }
                        }
                    }
                }
                DiffOp::Insert(_) => {
                    let mut ins_wrapper: Option<NodeId> = None;
                    while i < ops.len() {
                        let DiffOp::Insert(nj) = ops[i] else {
                            break;
                        };
                        if marker_idx < markers.len() && markers[marker_idx].before_token <= nj {
                            ins_wrapper = None;
                            flush_markers_before(
                                self.new_tree,
                                new_p,
                                &markers,
                                &mut marker_idx,
                                nj,
                            )?;
                        }
                        match &new_tokens[nj].payload {
                            TokenPayload::Text(_) => {
                                let mut text = String::new();
                                let start_nj = nj;
                                while i < ops.len() {
                                    if let DiffOp::Insert(nj2) = ops[i] {
                                        if nj2 > start_nj
                                            && marker_idx < markers.len()
                                            && markers[marker_idx].before_token <= nj2
                                        {
                                            break;
                                        }
                                        if let TokenPayload::Text(s) = &new_tokens[nj2].payload
                                            && new_tokens[nj2].rpr == new_tokens[start_nj].rpr
                                        {
                                            text.push_str(s);
                                            i += 1;
                                            continue;
                                        }
                                    }
                                    break;
                                }
                                let run = self.build_inserted_text_run(
                                    &text,
                                    new_tokens[start_nj].rpr_node,
                                )?;
                                let ins = match ins_wrapper {
                                    Some(w) => w,
                                    None => {
                                        let w = self.new_tree.create_element(Some(W), "w:ins")?;
                                        self.stamp_revision(w)?;
                                        self.new_tree.append(new_p, w)?;
                                        ins_wrapper = Some(w);
                                        w
                                    }
                                };
                                self.new_tree.append(ins, run)?;
                            }
                            TokenPayload::Special { node } => {
                                let run = self
                                    .build_inserted_special_run(*node, new_tokens[nj].rpr_node)?;
                                let ins = match ins_wrapper {
                                    Some(w) => w,
                                    None => {
                                        let w = self.new_tree.create_element(Some(W), "w:ins")?;
                                        self.stamp_revision(w)?;
                                        self.new_tree.append(new_p, w)?;
                                        ins_wrapper = Some(w);
                                        w
                                    }
                                };
                                self.new_tree.append(ins, run)?;
                                i += 1;
                            }
                            TokenPayload::Opaque { nodes } => {
                                ins_wrapper = None;
                                self.append_inserted_opaque(new_p, nodes)?;
                                i += 1;
                            }
                        }
                    }
                }
            }
        }

        // Flush any remaining markers at the end of the paragraph.
        flush_markers_before(
            self.new_tree,
            new_p,
            &markers,
            &mut marker_idx,
            new_tokens.len(),
        )?;
        Ok(true)
    }

    /// Records `<w:pPrChange>` inside `new_p`'s `<w:pPr>` holding `old_p`'s
    /// base paragraph properties (`CT_PPrBase`).
    fn record_ppr_change(&mut self, old_p: NodeId, new_p: NodeId) -> Result<(), Error> {
        let ppr = match self.new_tree.child(new_p, Some(W), "pPr")? {
            Some(pr) => pr,
            None => {
                let pr = self.new_tree.create_element(Some(W), "w:pPr")?;
                self.new_tree.insert(new_p, 0, pr)?;
                pr
            }
        };
        // Remove any pre-existing `pPrChange` so there is at most one.
        if let Some(existing) = self.new_tree.child(ppr, Some(W), "pPrChange")? {
            self.new_tree.detach(existing)?;
        }
        let change = self.new_tree.create_element(Some(W), "w:pPrChange")?;
        self.stamp_revision(change)?;
        let old_ppr_el = self.new_tree.create_element(Some(W), "w:pPr")?;
        if let Some(src_ppr) = self.old_tree.child(old_p, Some(W), "pPr")? {
            // Collect `CT_PPrBase` children in schema order.
            let mut base_kids: Vec<(usize, NodeId)> = Vec::new();
            for c in self.old_tree.elements(src_ppr)? {
                if let Some(name) = self.old_tree.name(c)?
                    && name.namespace == Some(W)
                {
                    if matches!(name.local, "rPr" | "sectPr" | "pPrChange") {
                        continue;
                    }
                    let pos = PPR_ORDER
                        .iter()
                        .position(|&o| o == name.local)
                        .unwrap_or(usize::MAX);
                    base_kids.push((pos, c));
                }
            }
            base_kids.sort_by_key(|&(pos, _)| pos);
            for (_, c) in base_kids {
                if let Some(imported) = self.import_node(c, false)? {
                    self.new_tree.append(old_ppr_el, imported)?;
                }
            }
        }
        self.new_tree.append(change, old_ppr_el)?;
        // `pPrChange` is always the last child of `w:pPr`.
        self.new_tree.append(ppr, change)?;
        Ok(())
    }

    /// Builds a `<w:rPr>` for an equal run, attaching `<w:rPrChange>` when
    /// `rpr_changed` is true.
    fn build_equal_rpr(
        &mut self,
        old_rpr_node: Option<NodeId>,
        new_rpr_node: Option<NodeId>,
        rpr_changed: bool,
    ) -> Result<Option<NodeId>, Error> {
        if !rpr_changed {
            return match new_rpr_node {
                Some(r) => Ok(Some(self.clone_rpr_base_in_new(r)?)),
                None => Ok(None),
            };
        }
        self.format_changes += 1;
        let rpr = match new_rpr_node {
            Some(r) => self.clone_rpr_base_in_new(r)?,
            None => self.new_tree.create_element(Some(W), "w:rPr")?,
        };
        let change = self.new_tree.create_element(Some(W), "w:rPrChange")?;
        self.stamp_revision(change)?;
        let old_rpr = self.new_tree.create_element(Some(W), "w:rPr")?;
        if let Some(src_rpr) = old_rpr_node {
            for c in self.old_tree.elements(src_rpr)? {
                if let Some(name) = self.old_tree.name(c)?
                    && name.namespace == Some(W)
                    && (name.local == "rPrChange"
                        || matches!(name.local, "ins" | "del" | "moveFrom" | "moveTo"))
                {
                    continue;
                }
                if let Some(imported) = self.import_node(c, false)? {
                    self.new_tree.append(old_rpr, imported)?;
                }
            }
        }
        self.new_tree.append(change, old_rpr)?;
        // `rPrChange` is always the last child of `w:rPr`.
        self.new_tree.append(rpr, change)?;
        Ok(Some(rpr))
    }

    fn clone_rpr_base_in_new(&mut self, rpr: NodeId) -> Result<NodeId, Error> {
        let out = self.new_tree.create_element(Some(W), "w:rPr")?;
        let kids: Vec<NodeId> = self.new_tree.elements(rpr)?.collect();
        for c in kids {
            if let Some(name) = self.new_tree.name(c)?
                && name.namespace == Some(W)
                && (name.local == "rPrChange"
                    || matches!(name.local, "ins" | "del" | "moveFrom" | "moveTo"))
            {
                continue;
            }
            let cloned = self.new_tree.deep_clone(c)?;
            self.new_tree.append(out, cloned)?;
        }
        Ok(out)
    }

    fn import_rpr_base_from_old(&mut self, rpr: NodeId) -> Result<NodeId, Error> {
        let out = self.new_tree.create_element(Some(W), "w:rPr")?;
        for c in self.old_tree.elements(rpr)? {
            if let Some(name) = self.old_tree.name(c)?
                && name.namespace == Some(W)
                && (name.local == "rPrChange"
                    || matches!(name.local, "ins" | "del" | "moveFrom" | "moveTo"))
            {
                continue;
            }
            if let Some(imported) = self.import_node(c, false)? {
                self.new_tree.append(out, imported)?;
            }
        }
        Ok(out)
    }

    fn make_text_elem(&mut self, local: &str, text: &str) -> Result<NodeId, Error> {
        let el = self.new_tree.create_element(Some(W), local)?;
        if text.starts_with(' ') || text.ends_with(' ') || text.contains("  ") {
            self.new_tree
                .set_attribute(el, Some(XML_NS), "xml:space", "preserve")?;
        }
        if !text.is_empty() {
            let tn = self.new_tree.create_text(text)?;
            self.new_tree.append(el, tn)?;
        }
        Ok(el)
    }

    fn build_equal_text_run(
        &mut self,
        text: &str,
        old_rpr: Option<NodeId>,
        new_rpr: Option<NodeId>,
        rpr_changed: bool,
    ) -> Result<NodeId, Error> {
        let run = self.new_tree.create_element(Some(W), "w:r")?;
        if let Some(rpr) = self.build_equal_rpr(old_rpr, new_rpr, rpr_changed)? {
            self.new_tree.append(run, rpr)?;
        }
        let t = self.make_text_elem("w:t", text)?;
        self.new_tree.append(run, t)?;
        Ok(run)
    }

    fn build_equal_special_run(
        &mut self,
        special_in_new: NodeId,
        old_rpr: Option<NodeId>,
        new_rpr: Option<NodeId>,
        rpr_changed: bool,
    ) -> Result<NodeId, Error> {
        let run = self.new_tree.create_element(Some(W), "w:r")?;
        if let Some(rpr) = self.build_equal_rpr(old_rpr, new_rpr, rpr_changed)? {
            self.new_tree.append(run, rpr)?;
        }
        let cloned = self.new_tree.deep_clone(special_in_new)?;
        self.new_tree.append(run, cloned)?;
        Ok(run)
    }

    fn build_inserted_text_run(
        &mut self,
        text: &str,
        new_rpr: Option<NodeId>,
    ) -> Result<NodeId, Error> {
        let run = self.new_tree.create_element(Some(W), "w:r")?;
        if let Some(r) = new_rpr {
            let rpr = self.clone_rpr_base_in_new(r)?;
            self.new_tree.append(run, rpr)?;
        }
        let t = self.make_text_elem("w:t", text)?;
        self.new_tree.append(run, t)?;
        Ok(run)
    }

    fn build_inserted_special_run(
        &mut self,
        special_in_new: NodeId,
        new_rpr: Option<NodeId>,
    ) -> Result<NodeId, Error> {
        let run = self.new_tree.create_element(Some(W), "w:r")?;
        if let Some(r) = new_rpr {
            let rpr = self.clone_rpr_base_in_new(r)?;
            self.new_tree.append(run, rpr)?;
        }
        let cloned = self.new_tree.deep_clone(special_in_new)?;
        self.new_tree.append(run, cloned)?;
        Ok(run)
    }

    fn build_deleted_text_run(
        &mut self,
        text: &str,
        old_rpr: Option<NodeId>,
    ) -> Result<NodeId, Error> {
        let run = self.new_tree.create_element(Some(W), "w:r")?;
        if let Some(r) = old_rpr {
            let rpr = self.import_rpr_base_from_old(r)?;
            self.new_tree.append(run, rpr)?;
        }
        let dt = self.make_text_elem("w:delText", text)?;
        self.new_tree.append(run, dt)?;
        Ok(run)
    }

    fn build_deleted_special_run(
        &mut self,
        special_in_old: NodeId,
        old_rpr: Option<NodeId>,
    ) -> Result<NodeId, Error> {
        let run = self.new_tree.create_element(Some(W), "w:r")?;
        if let Some(r) = old_rpr {
            let rpr = self.import_rpr_base_from_old(r)?;
            self.new_tree.append(run, rpr)?;
        }
        if let Some(imported) = self.import_node(special_in_old, true)? {
            self.new_tree.append(run, imported)?;
        }
        Ok(run)
    }

    /// Appends inserted opaque inline node(s) from `new_p`, wrapping their runs
    /// or math elements in `<w:ins>` in schema-valid positions.
    fn append_inserted_opaque(&mut self, new_p: NodeId, nodes: &[NodeId]) -> Result<(), Error> {
        // If all nodes are `<w:r>` (e.g. a complex field or a drawing run),
        // wrap them together in one `<w:ins>`.
        let all_runs = nodes
            .iter()
            .all(|&n| self.new_tree.is(n, Some(W), "r").unwrap_or(false));
        if all_runs && !nodes.is_empty() {
            let ins = self.new_tree.create_element(Some(W), "w:ins")?;
            self.stamp_revision(ins)?;
            for &n in nodes {
                self.new_tree.append(ins, n)?;
            }
            self.new_tree.append(new_p, ins)?;
            return Ok(());
        }
        for &n in nodes {
            self.new_tree.append(new_p, n)?;
            self.mark_inline_inserted(n)?;
        }
        Ok(())
    }

    /// Imports opaque inline node(s) from `old_p` into `new_p` and marks them
    /// as deleted in schema-valid positions.
    fn append_deleted_opaque(&mut self, new_p: NodeId, old_nodes: &[NodeId]) -> Result<(), Error> {
        let mut imported = Vec::new();
        for &n in old_nodes {
            if let Some(imp) = self.import_node(n, true)? {
                imported.push(imp);
            }
        }
        if imported.is_empty() {
            return Ok(());
        }
        let all_runs = imported
            .iter()
            .all(|&n| self.new_tree.is(n, Some(W), "r").unwrap_or(false));
        if all_runs {
            let del = self.new_tree.create_element(Some(W), "w:del")?;
            self.stamp_revision(del)?;
            for n in imported {
                rename_run_text_to_del(self.new_tree, n)?;
                self.new_tree.append(del, n)?;
            }
            self.new_tree.append(new_p, del)?;
            return Ok(());
        }
        for n in imported {
            self.new_tree.append(new_p, n)?;
            self.mark_inline_deleted(n)?;
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Table diffing
    // -----------------------------------------------------------------------

    /// Diffs two aligned tables. Returns `true` if any change was recorded,
    /// `false` if both tables were identical (left untouched).
    fn diff_tables(
        &mut self,
        old_tbl: NodeId,
        new_tbl: NodeId,
        container: NodeId,
    ) -> Result<bool, Error> {
        let old_rows: Vec<NodeId> = self
            .old_tree
            .elements(old_tbl)?
            .filter(|&c| self.old_tree.is(c, Some(W), "tr").unwrap_or(false))
            .collect();
        let new_rows: Vec<NodeId> = self
            .new_tree
            .elements(new_tbl)?
            .filter(|&c| self.new_tree.is(c, Some(W), "tr").unwrap_or(false))
            .collect();

        // Check structural compatibility for row/cell diffing:
        // no vertical merges (`vMerge`), and consistent column counts across
        // both tables.
        let old_compat = table_row_grid_widths(self.old_tree, &old_rows)?;
        let new_compat = table_row_grid_widths(self.new_tree, &new_rows)?;
        let compatible = match (old_compat, new_compat) {
            (Some(ow), Some(nw)) => ow == nw,
            _ => false,
        };

        if !compatible {
            // Fast check if the two tables are still canonically identical.
            if canon_element(self.old_tree, old_tbl, true)?
                == canon_element(self.new_tree, new_tbl, true)?
            {
                return Ok(false);
            }
            self.splice_deleted_block(old_tbl, container, Some(new_tbl))?;
            self.mark_inserted(new_tbl)?;
            return Ok(true);
        }

        let old_sigs: Vec<String> = old_rows
            .iter()
            .map(|&r| row_signature(self.old_tree, r))
            .collect::<Result<_, _>>()?;
        let new_sigs: Vec<String> = new_rows
            .iter()
            .map(|&r| row_signature(self.new_tree, r))
            .collect::<Result<_, _>>()?;

        let ops = diff_slices(&old_sigs, &new_sigs);
        let hunks = group_hunks(&ops);
        let mut any_changed = false;

        for hunk in hunks {
            match hunk {
                Hunk::Equal(oi, nj) => {
                    if self.diff_rows(old_rows[oi], new_rows[nj], new_tbl)? {
                        any_changed = true;
                    }
                }
                Hunk::Change { old, new } => {
                    any_changed = true;
                    let next_anchor = if new.end < new_rows.len() {
                        Some(new_rows[new.end])
                    } else {
                        None
                    };
                    let pairs = pair_hunk_items(old.clone(), new.clone(), |oi, nj| {
                        Some(text_similarity(&old_sigs[oi], &new_sigs[nj]))
                    });
                    let mut cur_o = old.start;
                    let mut cur_n = new.start;
                    for (po, pn) in pairs {
                        let anchor = Some(new_rows[pn]);
                        while cur_o < po {
                            self.splice_deleted_row(old_rows[cur_o], new_tbl, anchor)?;
                            cur_o += 1;
                        }
                        while cur_n < pn {
                            self.mark_row_inserted(new_rows[cur_n])?;
                            cur_n += 1;
                        }
                        self.diff_rows(old_rows[po], new_rows[pn], new_tbl)?;
                        cur_o = po + 1;
                        cur_n = pn + 1;
                    }
                    let rem_anchor = if cur_n < new.end {
                        Some(new_rows[cur_n])
                    } else {
                        next_anchor
                    };
                    while cur_o < old.end {
                        self.splice_deleted_row(old_rows[cur_o], new_tbl, rem_anchor)?;
                        cur_o += 1;
                    }
                    while cur_n < new.end {
                        self.mark_row_inserted(new_rows[cur_n])?;
                        cur_n += 1;
                    }
                }
            }
        }

        Ok(any_changed)
    }

    fn diff_rows(
        &mut self,
        old_row: NodeId,
        new_row: NodeId,
        new_tbl: NodeId,
    ) -> Result<bool, Error> {
        let old_cells: Vec<NodeId> = self
            .old_tree
            .elements(old_row)?
            .filter(|&c| self.old_tree.is(c, Some(W), "tc").unwrap_or(false))
            .collect();
        let new_cells: Vec<NodeId> = self
            .new_tree
            .elements(new_row)?
            .filter(|&c| self.new_tree.is(c, Some(W), "tc").unwrap_or(false))
            .collect();

        if old_cells.len() != new_cells.len() {
            self.splice_deleted_row(old_row, new_tbl, Some(new_row))?;
            self.mark_row_inserted(new_row)?;
            return Ok(true);
        }

        let mut any_changed = false;
        for (oc, nc) in old_cells.into_iter().zip(new_cells) {
            let s = self.diff_block_container(oc, nc, false)?;
            if s.changed > 0 || s.inserted > 0 || s.deleted > 0 {
                any_changed = true;
            }
        }
        Ok(any_changed)
    }

    fn splice_deleted_row(
        &mut self,
        old_row: NodeId,
        new_tbl: NodeId,
        anchor: Option<NodeId>,
    ) -> Result<(), Error> {
        if let Some(imported) = self.import_node(old_row, true)? {
            self.insert_at(new_tbl, anchor, imported)?;
            self.mark_row_deleted(imported)?;
        }
        Ok(())
    }

    fn mark_row_deleted(&mut self, tr: NodeId) -> Result<(), Error> {
        let pr = match self.new_tree.child(tr, Some(W), "trPr")? {
            Some(pr) => pr,
            None => {
                let pr = self.new_tree.create_element(Some(W), "w:trPr")?;
                match self.new_tree.child(tr, Some(W), "tblPrEx")? {
                    Some(ex) => self.new_tree.insert_after(ex, pr)?,
                    None => self.new_tree.insert(tr, 0, pr)?,
                }
                pr
            }
        };
        if self.new_tree.child(pr, Some(W), "del")?.is_none() {
            let del = self.new_tree.create_element(Some(W), "w:del")?;
            self.stamp_revision(del)?;
            match self.new_tree.child(pr, Some(W), "trPrChange")? {
                Some(change) => self.new_tree.insert_before(change, del)?,
                None => self.new_tree.append(pr, del)?,
            }
        }
        let paras: Vec<NodeId> = self
            .new_tree
            .descendants(tr)?
            .filter(|&n| self.new_tree.is(n, Some(W), "p").unwrap_or(false))
            .collect();
        for p in paras {
            revise::mark_deleted(self.new_tree, p, self.track, self.ids)?;
        }
        Ok(())
    }

    fn mark_row_inserted(&mut self, tr: NodeId) -> Result<(), Error> {
        let pr = match self.new_tree.child(tr, Some(W), "trPr")? {
            Some(pr) => pr,
            None => {
                let pr = self.new_tree.create_element(Some(W), "w:trPr")?;
                match self.new_tree.child(tr, Some(W), "tblPrEx")? {
                    Some(ex) => self.new_tree.insert_after(ex, pr)?,
                    None => self.new_tree.insert(tr, 0, pr)?,
                }
                pr
            }
        };
        if self.new_tree.child(pr, Some(W), "ins")?.is_none() {
            let ins = self.new_tree.create_element(Some(W), "w:ins")?;
            self.stamp_revision(ins)?;
            match self.new_tree.child(pr, Some(W), "trPrChange")? {
                Some(change) => self.new_tree.insert_before(change, ins)?,
                None => self.new_tree.append(pr, ins)?,
            }
        }
        let paras: Vec<NodeId> = self
            .new_tree
            .descendants(tr)?
            .filter(|&n| self.new_tree.is(n, Some(W), "p").unwrap_or(false))
            .collect();
        for p in paras {
            self.mark_paragraph_inserted(p)?;
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Block-level deletion / insertion marking & safe cross-document import
    // -----------------------------------------------------------------------

    fn splice_deleted_block(
        &mut self,
        old_block: NodeId,
        new_container: NodeId,
        anchor: Option<NodeId>,
    ) -> Result<(), Error> {
        if let Some(imported) = self.import_node(old_block, true)? {
            self.insert_at(new_container, anchor, imported)?;
            revise::mark_deleted(self.new_tree, imported, self.track, self.ids)?;
        }
        Ok(())
    }

    /// Marks an entire block (`w:p`, `w:tbl`, `w:sdt`) in `new_tree` as a
    /// tracked insertion.
    fn mark_inserted(&mut self, block: NodeId) -> Result<(), Error> {
        let all: Vec<NodeId> = std::iter::once(block)
            .chain(self.new_tree.descendants(block)?)
            .collect();
        for &n in &all {
            if self.new_tree.is(n, Some(W), "tr")? {
                let pr = match self.new_tree.child(n, Some(W), "trPr")? {
                    Some(pr) => pr,
                    None => {
                        let pr = self.new_tree.create_element(Some(W), "w:trPr")?;
                        match self.new_tree.child(n, Some(W), "tblPrEx")? {
                            Some(ex) => self.new_tree.insert_after(ex, pr)?,
                            None => self.new_tree.insert(n, 0, pr)?,
                        }
                        pr
                    }
                };
                if self.new_tree.child(pr, Some(W), "ins")?.is_none() {
                    let ins = self.new_tree.create_element(Some(W), "w:ins")?;
                    self.stamp_revision(ins)?;
                    match self.new_tree.child(pr, Some(W), "trPrChange")? {
                        Some(change) => self.new_tree.insert_before(change, ins)?,
                        None => self.new_tree.append(pr, ins)?,
                    }
                }
            }
        }
        for &n in &all {
            if self.new_tree.is(n, Some(W), "p")? {
                self.mark_paragraph_inserted(n)?;
            }
        }
        Ok(())
    }

    fn mark_paragraph_inserted(&mut self, p: NodeId) -> Result<(), Error> {
        let mut runs = Vec::new();
        let mut math = Vec::new();
        for n in self.new_tree.descendants(p)? {
            let Some(name) = self.new_tree.name(n)? else {
                continue;
            };
            let is_run = name.namespace == Some(W) && name.local == "r";
            let is_math = name.namespace == Some(M_NS) && name.local == "oMath";
            if !is_run && !is_math {
                continue;
            }
            if is_owned_by_paragraph(self.new_tree, p, n, "ins")? {
                if is_run { runs.push(n) } else { math.push(n) }
            }
        }
        for run in runs {
            let ins = self.new_tree.create_element(Some(W), "w:ins")?;
            self.stamp_revision(ins)?;
            self.new_tree.insert_before(run, ins)?;
            self.new_tree.append(ins, run)?;
        }
        for m in math {
            let parts: Vec<NodeId> = self.new_tree.elements(m)?.collect();
            for part in parts {
                let ins = self.new_tree.create_element(Some(W), "w:ins")?;
                self.stamp_revision(ins)?;
                self.new_tree.insert_before(part, ins)?;
                self.new_tree.append(ins, part)?;
            }
        }
        // Mark the paragraph mark as inserted.
        let ppr = match self.new_tree.child(p, Some(W), "pPr")? {
            Some(pr) => pr,
            None => {
                let pr = self.new_tree.create_element(Some(W), "w:pPr")?;
                self.new_tree.insert(p, 0, pr)?;
                pr
            }
        };
        let rpr = match self.new_tree.child(ppr, Some(W), "rPr")? {
            Some(r) => r,
            None => {
                let r = self.new_tree.create_element(Some(W), "w:rPr")?;
                let after = self.new_tree.elements(ppr)?.find(|&c| {
                    self.new_tree.is(c, Some(W), "sectPr").unwrap_or(false)
                        || self.new_tree.is(c, Some(W), "pPrChange").unwrap_or(false)
                });
                match after {
                    Some(a) => self.new_tree.insert_before(a, r)?,
                    None => self.new_tree.append(ppr, r)?,
                }
                r
            }
        };
        if self.new_tree.child(rpr, Some(W), "ins")?.is_none() {
            let ins = self.new_tree.create_element(Some(W), "w:ins")?;
            self.stamp_revision(ins)?;
            self.new_tree.insert(rpr, 0, ins)?;
        }
        Ok(())
    }

    fn mark_inline_inserted(&mut self, node: NodeId) -> Result<(), Error> {
        if self.new_tree.is(node, Some(M_NS), "oMath")? {
            let parts: Vec<NodeId> = self.new_tree.elements(node)?.collect();
            for part in parts {
                let ins = self.new_tree.create_element(Some(W), "w:ins")?;
                self.stamp_revision(ins)?;
                self.new_tree.insert_before(part, ins)?;
                self.new_tree.append(ins, part)?;
            }
            return Ok(());
        }
        let mut runs = Vec::new();
        let mut math = Vec::new();
        for n in self.new_tree.descendants(node)? {
            let Some(name) = self.new_tree.name(n)? else {
                continue;
            };
            let is_run = name.namespace == Some(W) && name.local == "r";
            let is_math = name.namespace == Some(M_NS) && name.local == "oMath";
            if !is_run && !is_math {
                continue;
            }
            if is_owned_by_paragraph(self.new_tree, node, n, "ins")? {
                if is_run { runs.push(n) } else { math.push(n) }
            }
        }
        for run in runs {
            let ins = self.new_tree.create_element(Some(W), "w:ins")?;
            self.stamp_revision(ins)?;
            self.new_tree.insert_before(run, ins)?;
            self.new_tree.append(ins, run)?;
        }
        for m in math {
            let parts: Vec<NodeId> = self.new_tree.elements(m)?.collect();
            for part in parts {
                let ins = self.new_tree.create_element(Some(W), "w:ins")?;
                self.stamp_revision(ins)?;
                self.new_tree.insert_before(part, ins)?;
                self.new_tree.append(ins, part)?;
            }
        }
        Ok(())
    }

    fn mark_inline_deleted(&mut self, node: NodeId) -> Result<(), Error> {
        if self.new_tree.is(node, Some(M_NS), "oMath")? {
            let parts: Vec<NodeId> = self.new_tree.elements(node)?.collect();
            for part in parts {
                let del = self.new_tree.create_element(Some(W), "w:del")?;
                self.stamp_revision(del)?;
                self.new_tree.insert_before(part, del)?;
                self.new_tree.append(del, part)?;
            }
            return Ok(());
        }
        let mut runs = Vec::new();
        let mut math = Vec::new();
        for n in self.new_tree.descendants(node)? {
            let Some(name) = self.new_tree.name(n)? else {
                continue;
            };
            let is_run = name.namespace == Some(W) && name.local == "r";
            let is_math = name.namespace == Some(M_NS) && name.local == "oMath";
            if !is_run && !is_math {
                continue;
            }
            if is_owned_by_paragraph(self.new_tree, node, n, "del")? {
                if is_run { runs.push(n) } else { math.push(n) }
            }
        }
        for run in runs {
            rename_run_text_to_del(self.new_tree, run)?;
            let del = self.new_tree.create_element(Some(W), "w:del")?;
            self.stamp_revision(del)?;
            self.new_tree.insert_before(run, del)?;
            self.new_tree.append(del, run)?;
        }
        for m in math {
            let parts: Vec<NodeId> = self.new_tree.elements(m)?.collect();
            for part in parts {
                let del = self.new_tree.create_element(Some(W), "w:del")?;
                self.stamp_revision(del)?;
                self.new_tree.insert_before(part, del)?;
                self.new_tree.append(del, part)?;
            }
        }
        Ok(())
    }

    /// Safely copies a node from `old_tree` into `new_tree`, stripping
    /// conflicting bookmark/comment/revision markers and dangling relationship
    /// references so the result is always ECMA-376 valid.
    fn import_node(&mut self, src: NodeId, for_deletion: bool) -> Result<Option<NodeId>, Error> {
        match self.old_tree.kind(src)? {
            NodeKind::Text | NodeKind::CData => {
                let Some(txt) = self.old_tree.text(src)? else {
                    return Ok(None);
                };
                Ok(Some(self.new_tree.create_text(&txt)?))
            }
            NodeKind::Element => {
                let Some(name) = self.old_tree.name(src)? else {
                    return Ok(None);
                };
                if name.namespace == Some(W) {
                    // Never import bookmarks, comment markers, or old revision
                    // change records that could collide with `new_tree`.
                    if matches!(
                        name.local,
                        "bookmarkStart"
                            | "bookmarkEnd"
                            | "commentRangeStart"
                            | "commentRangeEnd"
                            | "commentReference"
                            | "proofErr"
                            | "permStart"
                            | "permEnd"
                            | "sectPr"
                    ) || name.local.ends_with("Change")
                    {
                        return Ok(None);
                    }
                    // Strip footnote/endnote references when deleting from old
                    // so we don't reference notes missing from `new`.
                    if for_deletion
                        && matches!(name.local, "footnoteReference" | "endnoteReference")
                    {
                        return Ok(None);
                    }
                    // Strip drawings/pict/object whose relationship doesn't
                    // match in `new`.
                    if for_deletion
                        && matches!(name.local, "drawing" | "pict" | "object")
                        && !self.all_rels_valid_in_new(src)?
                    {
                        return Ok(None);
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

                let dst = self.new_tree.create_element(name.namespace, &qname)?;

                for attr in self.old_tree.attributes(src)? {
                    if is_transient_attr(attr.name.namespace, attr.name.local) {
                        continue;
                    }
                    // Skip broken `r:id` on hyperlinks (the hyperlink keeps
                    // its text/anchor cleanly without a dangling rel).
                    if attr.name.namespace == Some(R_NS)
                        && matches!(attr.name.local, "id" | "embed" | "link")
                        && !self.rel_matches_new(&attr.value)
                    {
                        continue;
                    }
                    let aqname = if attr.name.prefix.is_empty() {
                        if attr.name.namespace == Some(W) {
                            format!("w:{}", attr.name.local)
                        } else if attr.name.namespace == Some(XML_NS) {
                            format!("xml:{}", attr.name.local)
                        } else if attr.name.namespace == Some(R_NS) {
                            format!("r:{}", attr.name.local)
                        } else {
                            attr.name.local.to_string()
                        }
                    } else {
                        format!("{}:{}", attr.name.prefix, attr.name.local)
                    };
                    self.new_tree
                        .set_attribute(dst, attr.name.namespace, &aqname, &attr.value)?;
                }

                for c in self.old_tree.children(src)? {
                    if let Some(child) = self.import_node(c, for_deletion)? {
                        self.new_tree.append(dst, child)?;
                    }
                }
                Ok(Some(dst))
            }
            _ => Ok(None),
        }
    }

    fn rel_matches_new(&self, rid: &str) -> bool {
        match (self.old_rels.get(rid), self.new_rels.get(rid)) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }

    fn all_rels_valid_in_new(&self, root: NodeId) -> Result<bool, Error> {
        for n in std::iter::once(root).chain(self.old_tree.descendants(root)?) {
            if !self.old_tree.is_element(n)? {
                continue;
            }
            for attr in self.old_tree.attributes(n)? {
                if attr.name.namespace == Some(R_NS)
                    && matches!(attr.name.local, "id" | "embed" | "link")
                    && !self.rel_matches_new(&attr.value)
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn flush_markers_before(
    tree: &mut Tree,
    new_p: NodeId,
    markers: &[MarkerAnchor],
    marker_idx: &mut usize,
    token_pos: usize,
) -> Result<(), Error> {
    while *marker_idx < markers.len() && markers[*marker_idx].before_token <= token_pos {
        tree.append(new_p, markers[*marker_idx].node)?;
        *marker_idx += 1;
    }
    Ok(())
}

fn is_owned_by_paragraph(
    tree: &Tree,
    scope: NodeId,
    node: NodeId,
    skip_rev: &str,
) -> Result<bool, Error> {
    let mut up = tree.parent(node)?;
    while let Some(a) = up {
        if a == scope {
            break;
        }
        if let Some(an) = tree.name(a)? {
            let local = an.local;
            if (an.namespace == Some(W)
                && (local == skip_rev
                    || matches!(
                        local,
                        "p" | "txbxContent" | "drawing" | "pict" | "r" | "moveFrom" | "moveTo"
                    )))
                || local == "AlternateContent"
            {
                return Ok(false);
            }
        }
        up = tree.parent(a)?;
    }
    Ok(true)
}

fn rename_run_text_to_del(tree: &mut Tree, run: NodeId) -> Result<(), Error> {
    let texts: Vec<NodeId> = tree
        .descendants(run)?
        .filter(|&t| {
            tree.is(t, Some(W), "t").unwrap_or(false)
                || tree.is(t, Some(W), "instrText").unwrap_or(false)
        })
        .collect();
    for t in texts {
        let local = if tree.is(t, Some(W), "t")? {
            "w:delText"
        } else {
            "w:delInstrText"
        };
        tree.set_name(t, Some(W), local)?;
    }
    Ok(())
}

/// Returns the uniform grid width of a table if it has no vertical merges
/// (`vMerge`) and every row has the same grid column count; otherwise `None`.
fn table_row_grid_widths(tree: &Tree, rows: &[NodeId]) -> Result<Option<usize>, Error> {
    if rows.is_empty() {
        return Ok(Some(0));
    }
    let mut expected: Option<usize> = None;
    for &tr in rows {
        let mut width = 0usize;
        for tc in tree.elements(tr)? {
            if !tree.is(tc, Some(W), "tc")? {
                continue;
            }
            let mut span = 1usize;
            if let Some(tcpr) = tree.child(tc, Some(W), "tcPr")? {
                if tree.child(tcpr, Some(W), "vMerge")?.is_some() {
                    return Ok(None);
                }
                if let Some(gs) = tree.child(tcpr, Some(W), "gridSpan")?
                    && let Some(val) = tree.attribute(gs, Some(W), "val")?
                    && let Ok(n) = val.trim().parse::<usize>()
                {
                    span = n.max(1);
                }
            }
            width += span;
        }
        match expected {
            None => expected = Some(width),
            Some(e) if e != width => return Ok(None),
            _ => {}
        }
    }
    Ok(expected)
}

fn row_signature(tree: &Tree, tr: NodeId) -> Result<String, Error> {
    let mut out = String::new();
    let mut first = true;
    for tc in tree.elements(tr)? {
        if !tree.is(tc, Some(W), "tc")? {
            continue;
        }
        if !first {
            out.push('\t');
        }
        first = false;
        extract_inline_text(tree, tc, &mut out)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenize_words_spaces_punctuation() {
        assert_eq!(
            tokenize_text("The quick, brown fox!"),
            vec!["The", " ", "quick", ",", " ", "brown", " ", "fox", "!"]
        );
        assert_eq!(tokenize_text("  a  b "), vec!["  ", "a", "  ", "b", " "]);
        assert!(tokenize_text("").is_empty());
    }

    #[test]
    fn myers_diff_reconstructs_both_sides() {
        let a: Vec<&str> = vec!["a", "b", "c", "d", "e"];
        let b: Vec<&str> = vec!["a", "x", "c", "y", "z", "e"];
        let ops = diff_slices(&a, &b);
        let mut recon_a = Vec::new();
        let mut recon_b = Vec::new();
        for op in ops {
            match op {
                DiffOp::Equal(i, j) => {
                    assert_eq!(a[i], b[j]);
                    recon_a.push(a[i]);
                    recon_b.push(b[j]);
                }
                DiffOp::Delete(i) => recon_a.push(a[i]),
                DiffOp::Insert(j) => recon_b.push(b[j]),
            }
        }
        assert_eq!(recon_a, a);
        assert_eq!(recon_b, b);
    }

    #[test]
    fn myers_diff_handles_large_sequences() {
        let a: Vec<usize> = (0..1500).collect();
        let mut b = a.clone();
        b.remove(500);
        b.insert(1000, 9999);
        let ops = diff_slices(&a, &b);
        let deletes = ops
            .iter()
            .filter(|o| matches!(o, DiffOp::Delete(_)))
            .count();
        let inserts = ops
            .iter()
            .filter(|o| matches!(o, DiffOp::Insert(_)))
            .count();
        assert_eq!(deletes, 1);
        assert_eq!(inserts, 1);
    }
}
