//! Text replacement inside one paragraph.
//!
//! [`replace_in_paragraph`] swaps every non-overlapping occurrence of one
//! literal string for another in the text of a single paragraph. Runs
//! keep their formatting: the covered text nodes are replaced in place,
//! split at the edges of a match. Anything else a match would have to
//! cut through refuses the replacement with an error that names it, and
//! the document is unchanged.

use crate::view::walk;
use crate::xml::{NodeId, Tree, XML_NS};
use crate::{Document, Error, ns};

use super::Track;
use super::fields::copy_element;
use super::ids::Ids;
use super::place;
use super::xml::run_text;

const W: &str = ns::W;
const MC: &str = walk::MC;
const M_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";

/// Empty elements a match may span: bookmarks, comment anchors and
/// proofing marks. Anything else between the runs of a match refuses
/// it.
const PASS_THROUGH: &[&str] = &[
    "bookmarkStart",
    "bookmarkEnd",
    "commentRangeStart",
    "commentRangeEnd",
    "commentReference",
    "proofErr",
    "permStart",
    "permEnd",
];

/// Inline wrappers whose text reads as the paragraph's but whose
/// boundaries a match may not cross: the replacement lands where the
/// match began, so crossing one would move text across the structure.
/// Alternate-content branches count too: a match that starts in the
/// shown branch and ends outside it would land inside the branch.
const WRAPPERS: &[&str] = &["customXml", "smartTag", "dir", "bdo", "ruby", "rubyBase"];

/// Alternate-content containers, always part of the wrapper chain.
const BRANCHES: &[&str] = &["AlternateContent", "Choice", "Fallback"];

/// The author a revision element belongs to: `w:author` of an
/// insertion, a move or a property change. Missing or empty means
/// hand-made markup, which counts as someone else's; the reporting
/// layer names it, never the identity check.
fn revision_author(tree: &Tree, node: NodeId) -> Result<Option<String>, Error> {
    Ok(tree
        .attribute(node, Some(W), "author")?
        .map(|v| v.into_owned())
        .filter(|a| !a.is_empty()))
}

/// Adds an author once.
fn push_author(authors: &mut Vec<String>, author: String) {
    if !authors.contains(&author) {
        authors.push(author);
    }
}

/// The authors of pending changes a match would disturb: insertions
/// and moves holding covered text that belong to someone else — moves
/// always do — and property changes on covered runs that belong to
/// someone else. Sorted and deduplicated for a stable message.
fn foreign_authors(
    tree: &Tree,
    scope: NodeId,
    pieces: &[Piece],
    first: usize,
    last: usize,
    rev: &Track,
) -> Result<Vec<String>, Error> {
    let mut authors: Vec<String> = Vec::new();
    // Covered runs, once each.
    let mut runs: Vec<NodeId> = Vec::new();
    for piece in &pieces[first..=last] {
        let node = piece.node.expect("a boundary text node");
        let mut run = tree.parent(node)?;
        while let Some(r) = run {
            if tree.is(r, Some(W), "r")? {
                break;
            }
            run = tree.parent(r)?;
        }
        let Some(run) = run else {
            return Err(Error::Invalid("a run without a paragraph".to_string()));
        };
        if !runs.contains(&run) {
            runs.push(run);
        }
    }
    for run in runs {
        // A property change on the run itself. A missing author counts
        // as someone else's; only an explicit match is its own.
        if let Some(rpr) = tree.child(run, Some(W), "rPr")?
            && let Some(change) = tree.child(rpr, Some(W), "rPrChange")?
        {
            let author = revision_author(tree, change)?;
            if author.as_deref() != Some(rev.author.as_str()) {
                push_author(
                    &mut authors,
                    author.unwrap_or_else(|| "unknown".to_string()),
                );
            }
        }
        // Insertions and moves holding the run, up to the story: the
        // paragraph itself may sit in a tracked insertion. Moves always
        // belong to someone else: the engine never rewrites moved text.
        let mut ancestor = tree.parent(run)?;
        while let Some(a) = ancestor {
            if a == scope {
                break;
            }
            let name = tree.name(a)?;
            let tracked = name
                .as_ref()
                .is_some_and(|n| n.namespace == Some(W) && matches!(n.local, "ins" | "moveTo"));
            if tracked {
                let author = revision_author(tree, a)?;
                let foreign = name.as_ref().is_some_and(|n| n.local == "moveTo")
                    || author.as_deref() != Some(rev.author.as_str());
                if foreign {
                    push_author(
                        &mut authors,
                        author.unwrap_or_else(|| "unknown".to_string()),
                    );
                }
            }
            ancestor = tree.parent(a)?;
        }
    }
    authors.sort();
    Ok(authors)
}

/// What a match refuses to cut through, in plain words.
fn obstruction_name(local: &str) -> &'static str {
    match local {
        "hyperlink" => "a hyperlink",
        "fldSimple" | "fldChar" | "instrText" | "delInstrText" => "a field",
        "drawing" | "pict" | "object" => "a drawing",
        "footnoteReference" => "a footnote",
        "endnoteReference" => "an endnote",
        "sym" => "a symbol",
        "br" | "cr" => "a line break",
        "noBreakHyphen" => "a hyphen",
        "tab" => "a tab stop",
        "sdt" | "sdtContent" => "a content control",
        "ins" => "an inserted revision",
        "del" => "a deleted revision",
        "moveFrom" | "moveFromRangeStart" | "moveFromRangeEnd" => "a moved revision",
        "moveTo" | "moveToRangeStart" | "moveToRangeEnd" => "a moved revision",
        "customXml" => "a custom XML element",
        "smartTag" => "a smart tag",
        "dir" | "bdo" => "a directional wrapper",
        "ruby" => "a ruby annotation",
        "rubyBase" => "a ruby base",
        "AlternateContent" | "Choice" | "Fallback" => "an alternate content block",
        _ => "an inline object",
    }
}

/// One text piece of the paragraph, in document order.
struct Piece {
    /// The `w:t` node, or `None` for a tab.
    node: Option<NodeId>,
    /// Its text; a tab counts as one character.
    text: String,
    /// Why it cannot be replaced, if it cannot.
    blocked: Option<&'static str>,
    /// Protected content-control tag blocking this piece, if any.
    protected: Option<String>,
}

/// Options controlling text replacement protection rules.
#[derive(Debug, Clone, Default)]
pub struct ReplaceOptions {
    /// Allow editing inside protected content controls.
    pub allow_protected: bool,
    /// Extra protected content-control tag prefixes (in addition to defaults).
    pub protected_prefixes: Vec<String>,
}

/// Validates the replacement string and optional tracking metadata.
fn validate_with(with: &str, rev: Option<&Track>) -> Result<(), Error> {
    use crate::xml::chars::check_chars;
    if let Some(c) = with
        .chars()
        .find(|c| *c == '\t' || *c == '\n' || *c == '\r')
    {
        return Err(Error::Invalid(format!(
            "cannot replace across {c:?} in --with: tabs and line ends are not text a run holds"
        )));
    }
    if let Err(e) = check_chars(with) {
        return Err(Error::Invalid(format!("cannot use --with text: {e}")));
    }
    if let Some(rev) = rev {
        for (flag, s) in [("author", &rev.author), ("date", &rev.date)] {
            if let Err(e) = check_chars(s) {
                return Err(Error::Invalid(format!("cannot use tracking {flag}: {e}")));
            }
        }
    }
    Ok(())
}

/// Checks the replacement strings before a sweep: the find text must
/// not be empty, and neither string may hold a tab, a line ending or a
/// character XML cannot write. With a tracking author, the author and
/// date must be writable too, so a bad stamp fails before anything
/// changes instead of halfway through a match. The messages name
/// `--find` or `--with`, so a caller sweeping many paragraphs reports
/// one diagnostic for an argument no paragraph can take.
pub fn validate(find: &str, with: &str, rev: Option<&Track>) -> Result<(), Error> {
    use crate::xml::chars::check_chars;
    if find.is_empty() {
        return Err(Error::Invalid("cannot replace an empty string".to_string()));
    }
    for (flag, s) in [("--find", find), ("--with", with)] {
        if let Some(c) = s.chars().find(|c| *c == '\t' || *c == '\n' || *c == '\r') {
            return Err(Error::Invalid(format!(
                "cannot replace across {c:?} in {flag}: tabs and line ends are not text a run holds"
            )));
        }
        if let Err(e) = check_chars(s) {
            return Err(Error::Invalid(format!("cannot use {flag} text: {e}")));
        }
    }
    if let Some(rev) = rev {
        for (flag, s) in [("author", &rev.author), ("date", &rev.date)] {
            if let Err(e) = check_chars(s) {
                return Err(Error::Invalid(format!("cannot use tracking {flag}: {e}")));
            }
        }
    }
    Ok(())
}

/// Replaces every non-overlapping occurrence of `find` with `with` in
/// the text of one paragraph and reports how many it replaced.
///
/// Both strings are literal text without tabs or line ends, and `find`
/// must not be empty. The paragraph is a paragraph of the views, in any
/// story; runs keep their formatting, split at the edges of a match.
/// Text the reader sees but that is not plain paragraph text — field
/// results, hyperlinks, inserted revisions — is not replaced: a match
/// that touches it is an error that names it. Anything else a match
/// would have to cut through is an error too, and the document is
/// unchanged.
///
/// With a tracking author, the covered runs are wrapped in a deletion
/// by that author instead of removed, and the replacement goes in an
/// insertion after it; a match that would disturb another author's
/// pending change is a [`Error::ForeignRevision`].
pub fn replace_in_paragraph(
    doc: &mut Document,
    para: NodeId,
    find: &str,
    with: &str,
    rev: Option<&Track>,
) -> Result<usize, Error> {
    replace_in_paragraph_with_options(doc, para, find, with, rev, &ReplaceOptions::default())
}

/// Like [`replace_in_paragraph`], with explicit protection options.
pub fn replace_in_paragraph_with_options(
    doc: &mut Document,
    para: NodeId,
    find: &str,
    with: &str,
    rev: Option<&Track>,
    opts: &ReplaceOptions,
) -> Result<usize, Error> {
    // The single-paragraph path skips the document snapshot: its
    // per-paragraph undo log already rolls back a failed match, and a
    // whole-package copy would blow the replacement time budget.
    validate(find, with, rev)?;
    let mut report = replace_each(doc, &[para], &MatchMode::Literal(find), with, rev, opts)?;
    if let Some((_, error)) = report.refused.pop() {
        return Err(error);
    }
    Ok(report.replaced.pop().map(|(_, n)| n).unwrap_or(0))
}

/// Replaces `find` with `with` in `para`, considering only text after the
/// last field in the paragraph.
pub fn replace_after_last_field_in_paragraph_with_options(
    doc: &mut Document,
    para: NodeId,
    find: &str,
    with: &str,
    rev: Option<&Track>,
    opts: &ReplaceOptions,
) -> Result<usize, Error> {
    validate(find, with, rev)?;
    let mut report = replace_each(
        doc,
        &[para],
        &MatchMode::AfterLastField(find),
        with,
        rev,
        opts,
    )?;
    if let Some((_, error)) = report.refused.pop() {
        return Err(error);
    }
    Ok(report.replaced.pop().map(|(_, n)| n).unwrap_or(0))
}

/// What replacing many paragraphs did: the count per paragraph that
/// changed, and the error per paragraph that refused.
#[derive(Debug, Default)]
pub struct BatchReport {
    /// The paragraphs replaced with their counts, in sweep order.
    pub replaced: Vec<(NodeId, usize)>,
    /// The paragraphs refused with why, in sweep order.
    pub refused: Vec<(NodeId, Error)>,
}

/// Replaces `find` with `with` in each paragraph and reports what
/// each did.
///
/// Paragraphs come from the document's views, in any stories; each is
/// replaced as [`replace_in_paragraph`] would replace it, with the same
/// refusals. One walk per story seeds every paragraph's field depth,
/// and one undo log per paragraph rolls a paragraph back if one of its
/// matches fails. The sweep is atomic: a refusal or error anywhere
/// restores the whole document through the document snapshot, so a
/// caller holding the handle never sees partial edits. Snapshots keep
/// tree identity, so paragraph handles stay good across the restore.
pub fn replace_all(
    doc: &mut Document,
    paras: &[NodeId],
    find: &str,
    with: &str,
    rev: Option<&Track>,
) -> Result<BatchReport, Error> {
    replace_all_with_options(doc, paras, find, with, rev, &ReplaceOptions::default())
}

/// Like [`replace_all`], with explicit protection options.
pub fn replace_all_with_options(
    doc: &mut Document,
    paras: &[NodeId],
    find: &str,
    with: &str,
    rev: Option<&Track>,
    opts: &ReplaceOptions,
) -> Result<BatchReport, Error> {
    validate(find, with, rev)?;
    let backup = doc.snapshot();
    match replace_each(doc, paras, &MatchMode::Literal(find), with, rev, opts) {
        Ok(report) => {
            if report.refused.is_empty() {
                Ok(report)
            } else {
                doc.restore(backup);
                Ok(report)
            }
        }
        Err(error) => {
            doc.restore(backup);
            Err(error)
        }
    }
}

/// Like [`replace_all_with_options`], matching a regex against each
/// paragraph's text so anchors and boundaries apply per paragraph.
pub fn replace_all_regex_with_options(
    doc: &mut Document,
    paras: &[NodeId],
    re: &regex::Regex,
    with: &str,
    rev: Option<&Track>,
    opts: &ReplaceOptions,
) -> Result<BatchReport, Error> {
    validate_with(with, rev)?;
    let backup = doc.snapshot();
    match replace_each(doc, paras, &MatchMode::Regex(re), with, rev, opts) {
        Ok(report) => {
            if report.refused.is_empty() {
                Ok(report)
            } else {
                doc.restore(backup);
                Ok(report)
            }
        }
        Err(error) => {
            doc.restore(backup);
            Err(error)
        }
    }
}

enum MatchMode<'a> {
    Literal(&'a str),
    AfterLastField(&'a str),
    Regex(&'a regex::Regex),
}

/// The sweep itself: groups paragraphs by part, seeds every scope in
/// one walk, and replaces right to left within each paragraph.
fn replace_each(
    doc: &mut Document,
    paras: &[NodeId],
    mode: &MatchMode<'_>,
    with: &str,
    rev: Option<&Track>,
    opts: &ReplaceOptions,
) -> Result<BatchReport, Error> {
    use std::collections::HashMap;
    let stories = place::stories(doc)?;
    // Group the paragraphs by part, keeping sweep order.
    let mut by_part: Vec<(String, Vec<NodeId>)> = Vec::new();
    let mut report = BatchReport::default();
    for &para in paras {
        match stories
            .iter()
            .find(|(p, _)| doc.parsed(p).is_some_and(|t| t.kind(para).is_ok()))
        {
            Some((part, _)) => match by_part.iter_mut().find(|(p, _)| p == part) {
                Some((_, paras)) => paras.push(para),
                None => by_part.push((part.clone(), vec![para])),
            },
            None => report.refused.push((
                para,
                Error::Invalid(
                    "the paragraph is a node of no story of this document; take it from this document's views"
                        .into(),
                ),
            )),
        }
    }
    for (part, paras) in by_part {
        // Revision ids are collected for the part on the first tracked
        // match that applies, not up front: most paragraphs match
        // nothing, and the scan costs a tree walk of its own.
        let mut ids: Option<Ids> = None;
        // Seed every paragraph in one walk per scope.
        let mut scoped: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
        {
            let tree = doc.xml(&part)?;
            for &para in &paras {
                scoped
                    .entry(scope_root(tree, para)?)
                    .or_default()
                    .push(para);
            }
        }
        let mut seeds: HashMap<NodeId, (NodeId, i32)> = HashMap::new();
        for (scope, paras) in &scoped {
            let tree = doc.xml(&part)?;
            // A scope detached from the part — a text box pulled out of
            // the tree, for example — holds no replaceable paragraphs:
            // the seed walk below would find them anyway, and the edit
            // would never serialize. They report as detached below.
            if !reachable(tree, *scope)? {
                continue;
            }
            let mut depth = 0i32;
            let mut pending: std::collections::HashSet<NodeId> = paras.iter().copied().collect();
            for node in tree.descendants(*scope)? {
                if pending.remove(&node) {
                    seeds.insert(node, (*scope, depth));
                    if pending.is_empty() {
                        break;
                    }
                    continue;
                }
                if !tree.is(node, Some(W), "fldChar")? {
                    continue;
                }
                if excluded(tree, *scope, node, false)? {
                    continue;
                }
                match tree.attribute(node, Some(W), "fldCharType")?.as_deref() {
                    Some("begin") => depth += 1,
                    Some("end") => depth = (depth - 1).max(0),
                    _ => {}
                }
            }
        }
        for &para in &paras {
            let Some(&(scope, seed)) = seeds.get(&para) else {
                // Detached or otherwise unreachable: reported, not skipped.
                report.refused.push((
                    para,
                    Error::Invalid("the paragraph is not attached to its story".to_string()),
                ));
                continue;
            };
            match replace_one(
                doc, &part, scope, seed, para, mode, with, rev, opts, &mut ids,
            ) {
                Ok(n) => report.replaced.push((para, n)),
                Err(e) => report.refused.push((para, e)),
            }
        }
    }
    Ok(report)
}

/// Replaces every match in one paragraph whose seeds are known: checks
/// the paragraph, validates every match, then applies them right to
/// left under one part snapshot.
#[allow(clippy::too_many_arguments)]
fn replace_one(
    doc: &mut Document,
    part: &str,
    scope: NodeId,
    seed: i32,
    para: NodeId,
    mode: &MatchMode<'_>,
    with: &str,
    rev: Option<&Track>,
    opts: &ReplaceOptions,
    ids: &mut Option<Ids>,
) -> Result<usize, Error> {
    {
        let tree = doc.xml(part)?;
        let Some(name) = tree.name(para)? else {
            return Err(Error::Invalid("the paragraph is not an element".into()));
        };
        if name.namespace != Some(W) || name.local != "p" {
            return Err(Error::Invalid(format!(
                "the paragraph is a {} element, not a paragraph",
                name.local
            )));
        }
    }
    // The text pieces of the paragraph, in document order. Tabs count as
    // the characters the reader sees, so no match ever spans one. Visible
    // hyperlink, field-result and inserted-revision text is included but
    // marked, so a match that touches it refuses; deleted and moved-away
    // text, and text outside the chosen alternate-content branch, is left
    // out entirely. Field ownership starts from the story, so a field
    // that began in an earlier paragraph still holds its result here.
    let (pieces, offsets, after_field) = {
        let tree = doc.xml(part)?;
        pieces_of(tree, scope, seed, para, rev, opts)?
    };
    let haystack: String = pieces.iter().map(|p| p.text.as_str()).collect();
    let mut matches: Vec<(usize, usize)> = Vec::new();
    match mode {
        MatchMode::Literal(find) => {
            let mut from = 0;
            while let Some(at) = haystack[from..].find(find) {
                matches.push((from + at, find.len()));
                from += at + find.len();
            }
        }
        MatchMode::AfterLastField(find) => {
            if let Some(tail) = haystack.get(after_field..) {
                if tail.ends_with(find) {
                    matches.push((haystack.len() - find.len(), find.len()));
                } else if let Some(at) = tail.rfind(find) {
                    matches.push((after_field + at, find.len()));
                }
            }
        }
        MatchMode::Regex(re) => {
            for m in re.find_iter(&haystack) {
                let s = m.as_str();
                if !s.is_empty() {
                    matches.push((m.start(), m.len()));
                }
            }
        }
    }
    if matches.is_empty() {
        return Ok(0);
    }
    // Validate every match before changing anything. The seed cannot
    // move: an edit never touches a field marker outside the paragraph.
    {
        let tree = doc.xml(part)?;
        for &(start, len) in &matches {
            locate(tree, scope, para, &pieces, &offsets, start, len, rev)?;
        }
    }
    // One paragraph log rolls the paragraph back if a match fails:
    // every mutation is recorded, the arena is truncated to the
    // checkpoint, the recorded flags keep the serializer from rewriting
    // what the edit never touched, and no node budget leaks into the
    // next paragraph.
    let mut undo: Vec<Undo> = Vec::new();
    let (checkpoint, clean) = {
        let tree = doc.xml(part)?;
        (tree.checkpoint(), tree.flags_snapshot())
    };
    // Revision ids are collected on the first paragraph that actually
    // applies a tracked match: most paragraphs match nothing, and the
    // scan costs a tree walk of its own.
    if rev.is_some() && ids.is_none() {
        let owned = part.to_string();
        *ids = Some(Ids::collect(
            doc,
            std::slice::from_ref(&owned),
            super::ids::seed(doc),
        )?);
    }
    let mut count = 0;
    // Right to left, so an edit never moves an earlier match. Each match
    // walks the paragraph afresh, so every node and offset is current;
    // the undo log puts the document back if one fails.
    for (start, len) in matches.into_iter().rev() {
        match apply_match(
            doc, part, scope, seed, para, start, len, with, rev, opts, ids, &mut undo,
        ) {
            Ok(()) => count += 1,
            Err(e) => {
                let tree = doc.xml(part)?;
                rollback(tree, undo, checkpoint, &clean)?;
                return Err(e);
            }
        }
    }
    Ok(count)
}

/// Whether a scope container is attached to its part: the story
/// containers the walk starts from, and anything they hold, serialize.
/// A detached container — or a paragraph in one — reports as detached
/// instead of seeding matches that would never be written.
fn reachable(tree: &Tree, scope: NodeId) -> Result<bool, Error> {
    let root = tree.root_element();
    if scope == root {
        return Ok(true);
    }
    for a in tree.ancestors(scope)? {
        if a == root {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The story container that holds a paragraph: the body, a header or
/// footer, a note, a comment, or the text box around it. Field depth is
/// counted from here, so text boxes stay stories of their own.
fn scope_root(tree: &Tree, para: NodeId) -> Result<NodeId, Error> {
    let mut cur = tree.parent(para)?;
    while let Some(c) = cur {
        if tree.is(c, Some(W), "body")?
            || tree.is(c, Some(W), "hdr")?
            || tree.is(c, Some(W), "ftr")?
            || tree.is(c, Some(W), "footnote")?
            || tree.is(c, Some(W), "endnote")?
            || tree.is(c, Some(W), "comment")?
            || tree.is(c, Some(W), "txbxContent")?
        {
            return Ok(c);
        }
        cur = tree.parent(c)?;
    }
    Ok(tree.root_element())
}

/// Whether `node` sits under the branch of an alternate-content element
/// that the views show: the chosen branch, if any.
fn under_chosen(tree: &Tree, ac: NodeId, node: NodeId) -> Result<bool, Error> {
    let Some(branch) = walk::choose(tree, ac)? else {
        return Ok(false);
    };
    if branch == node {
        return Ok(true);
    }
    let mut cur = tree.parent(node)?;
    while let Some(c) = cur {
        if c == ac {
            return Ok(false);
        }
        if c == branch {
            return Ok(true);
        }
        cur = tree.parent(c)?;
    }
    Ok(false)
}

/// Whether the content of `node` is left out between `stop` (exclusive)
/// and the node: deleted and moved-away revisions, foreign text boxes,
/// and alternate-content branches the views do not show. Paragraph text
/// additionally leaves out nested block structures, which have
/// paragraphs of their own; field depth counts across paragraphs, so it
/// does not.
fn excluded(tree: &Tree, stop: NodeId, node: NodeId, for_text: bool) -> Result<bool, Error> {
    let mut cur = tree.parent(node)?;
    while let Some(a) = cur {
        if a == stop {
            break;
        }
        let name = tree.name(a)?;
        let w_local = name
            .as_ref()
            .filter(|n| n.namespace == Some(W))
            .map(|n| n.local);
        match w_local {
            Some("del" | "moveFrom") => return Ok(true),
            // Ruby annotations are not the paragraph's text: the views
            // skip `w:rt`, and markers there change no field.
            Some("rt") => return Ok(true),
            Some("txbxContent") => {
                if a != stop {
                    return Ok(true);
                }
            }
            Some("p" | "tbl" | "tr" | "tc") if for_text => return Ok(true),
            _ => {}
        }
        if name.is_some_and(|n| n.namespace == Some(MC) && n.local == "AlternateContent")
            && !under_chosen(tree, a, node)?
        {
            return Ok(true);
        }
        cur = tree.parent(a)?;
    }
    Ok(false)
}

/// Collects the text pieces of a paragraph: every `w:t` and `w:tab` in
/// document order that the views show, except inside deleted and
/// moved-away revisions and nested block structures. Non-editable text
/// reports what holds it; complex-field ownership starts at `seed`, the
/// depth from the story. With a tracking author, text inside that
/// author's insertions stays editable: replacing it wraps it like any
/// other text, and only another author's pending change refuses the
/// match.
fn pieces_of(
    tree: &Tree,
    scope: NodeId,
    seed: i32,
    para: NodeId,
    rev: Option<&Track>,
    opts: &ReplaceOptions,
) -> Result<(Vec<Piece>, Vec<usize>, usize), Error> {
    // A paragraph the views do not show has no replaceable text. The
    // nested-block rule does not apply here: cells hold paragraphs.
    if excluded(tree, scope, para, false)? {
        return Ok((Vec::new(), vec![0], 0));
    }
    let mut depth = seed;
    // The text nodes in order with the field depth at each: replay the
    // markers as they come. Also record how many text nodes preceded the last
    // field boundary so empty cached fields still advance `after_field`.
    let mut texts: Vec<(NodeId, bool)> = Vec::new();
    let mut last_field_text_end = 0usize;
    for node in tree.descendants(para)? {
        if tree.is(node, Some(W), "fldChar")? {
            if excluded(tree, para, node, false)? {
                continue;
            }
            match tree.attribute(node, Some(W), "fldCharType")?.as_deref() {
                Some("begin") => depth += 1,
                Some("end") => {
                    depth = (depth - 1).max(0);
                    if depth == 0 {
                        last_field_text_end = texts.len();
                    }
                }
                _ => {}
            }
            continue;
        }
        if tree.is(node, Some(W), "fldSimple")? {
            if !excluded(tree, para, node, false)? {
                last_field_text_end = texts.len();
            }
            continue;
        }
        if tree.is(node, Some(W), "t")? || tree.is(node, Some(W), "tab")? {
            if excluded(tree, para, node, true)? {
                continue;
            }
            texts.push((node, depth > 0));
        }
    }
    let mut pieces: Vec<Piece> = Vec::new();
    let mut after_field = 0usize;
    let mut byte_pos = 0usize;
    for (idx, (node, owned)) in texts.into_iter().enumerate() {
        let mut blocked: Option<&'static str> = if owned { Some("a field") } else { None };
        let mut protected: Option<String> = None;
        // Insertions, moves and content controls hold the paragraph from
        // above it too: a tracked-inserted paragraph is wrapped in `w:ins`
        // around the paragraph itself. Walk to the story container, not
        // just the paragraph. With a tracking author, that author's own
        // insertions stay editable and never block; anything else a match
        // touches is refused, by name without tracking and as a foreign
        // revision with it.
        let mut ancestor = tree.parent(node)?;
        while let Some(a) = ancestor {
            if a == scope {
                break;
            }
            let name = tree.name(a)?;
            let local = name.as_ref().map(|n| (n.namespace, n.local));
            match local {
                Some((Some(W), "hyperlink")) => blocked = blocked.or(Some("a hyperlink")),
                Some((Some(W), "fldSimple")) => blocked = blocked.or(Some("a field")),
                Some((Some(W), "ins")) => {
                    // Without tracking every insertion refuses; with it,
                    // authorship is decided per match, so only another
                    // author's pending change refuses.
                    if rev.is_none() {
                        blocked = blocked.or(Some("an inserted revision"));
                    }
                }
                Some((Some(W), "moveTo")) => {
                    if rev.is_none() {
                        blocked = blocked.or(Some("a moved revision"));
                    }
                }
                Some((Some(W), "sdt")) => {
                    let tag = super::protect::sdt_tag(tree, a)?;
                    if let Some(tag) = tag
                        && super::protect::is_protected_tag(&tag, &opts.protected_prefixes)
                    {
                        if !opts.allow_protected {
                            protected = protected.or(Some(tag));
                        }
                    } else {
                        blocked = blocked.or(Some("a content control"));
                    }
                }
                Some((Some(W), "sdtContent")) => {
                    // Defer to the enclosing w:sdt check above; if there is no
                    // enclosing w:sdt, treat as a generic content control.
                    let has_sdt = tree
                        .parent(a)?
                        .is_some_and(|p| tree.is(p, Some(W), "sdt").unwrap_or(false));
                    if !has_sdt {
                        blocked = blocked.or(Some("a content control"));
                    }
                }
                _ => {}
            }
            ancestor = tree.parent(a)?;
        }
        let is_tab = tree.is(node, Some(W), "tab")?;
        let text = if is_tab {
            "\t".to_string()
        } else {
            tree.text_content(node)?
        };
        if text.is_empty() {
            continue;
        }
        byte_pos += text.len();
        if idx < last_field_text_end || blocked == Some("a field") {
            after_field = byte_pos;
        }
        pieces.push(Piece {
            node: if is_tab { None } else { Some(node) },
            text,
            blocked,
            protected,
        });
    }
    let mut offsets = vec![0usize];
    for piece in &pieces {
        offsets.push(offsets.last().expect("an offset") + piece.text.len());
    }
    Ok((pieces, offsets, after_field))
}

/// A match located in a fresh walk: the indices of its first and last
/// pieces.
struct Located {
    first: usize,
    last: usize,
}

/// The inline wrappers around a text node, outermost first: the
/// structures a match may not cross.
fn wrapper_chain(tree: &Tree, para: NodeId, node: NodeId) -> Result<Vec<NodeId>, Error> {
    let mut chain = Vec::new();
    let mut cur = tree.parent(node)?;
    while let Some(a) = cur {
        if a == para {
            break;
        }
        if tree.name(a)?.is_some_and(|n| {
            (n.namespace == Some(W) && WRAPPERS.contains(&n.local))
                || (n.namespace == Some(MC) && BRANCHES.contains(&n.local))
        }) {
            chain.push(a);
        }
        cur = tree.parent(a)?;
    }
    chain.reverse();
    Ok(chain)
}

/// Validates one match and locates the nodes it covers.
///
/// Refuses anything but plain editable text runs with only empty
/// markers around the match. With a tracking author, a match that
/// would disturb another author's pending change is a foreign
/// revision instead of an invalid edit.
#[allow(clippy::too_many_arguments)]
fn locate(
    tree: &Tree,
    scope: NodeId,
    para: NodeId,
    pieces: &[Piece],
    offsets: &[usize],
    start: usize,
    len: usize,
    rev: Option<&Track>,
) -> Result<Located, Error> {
    let end = start + len;
    let first = offsets
        .iter()
        .rposition(|o| *o <= start)
        .ok_or_else(|| Error::Invalid("no text matches".to_string()))?;
    let last = offsets
        .iter()
        .rposition(|o| *o < end)
        .ok_or_else(|| Error::Invalid("no text matches".to_string()))?;
    // A match never starts or ends on a tab: it holds no tabs.
    for index in [first, last] {
        if pieces[index].node.is_none() {
            return Err(Error::Invalid(
                "cannot replace text that contains a tab stop".to_string(),
            ));
        }
    }
    // Every covered piece must be editable.
    for piece in &pieces[first..=last] {
        if let Some(tag) = &piece.protected {
            return Err(Error::Protected { tag: tag.clone() });
        }
        if let Some(why) = piece.blocked {
            return Err(Error::Invalid(format!(
                "cannot replace text that contains {why}"
            )));
        }
    }
    // A match that would disturb another author's pending change is a
    // foreign revision, not an invalid edit.
    if let Some(rev) = rev {
        let authors = foreign_authors(tree, scope, pieces, first, last, rev)?;
        if !authors.is_empty() {
            return Err(Error::ForeignRevision { authors });
        }
    }
    // Every covered piece must sit in the same wrappers: a match that
    // starts inside one and ends outside would move text across it.
    let first_chain = wrapper_chain(
        tree,
        para,
        pieces[first].node.expect("a boundary text node"),
    )?;
    for piece in &pieces[first + 1..=last] {
        let chain = wrapper_chain(tree, para, piece.node.expect("a boundary text node"))?;
        if chain != first_chain {
            // Name the wrapper the match would cross: the first one the
            // two pieces do not share.
            let mut culprit = None;
            for (i, node) in first_chain.iter().enumerate() {
                if chain.get(i) != Some(node) {
                    culprit = Some(*node);
                    break;
                }
            }
            let culprit = culprit
                .or_else(|| chain.get(first_chain.len()).copied())
                .or(first_chain.first().copied())
                .or(chain.first().copied());
            let local = match culprit {
                Some(n) => tree
                    .name(n)?
                    .map(|n| n.local.to_string())
                    .unwrap_or_default(),
                None => String::new(),
            };
            return Err(Error::Invalid(format!(
                "cannot replace text that contains {}",
                obstruction_name(&local)
            )));
        }
    }
    // Every element between the first and the last covered text node
    // must be a run, its properties or text, the paragraph properties,
    // or an empty marker.
    let mut flat: Vec<NodeId> = Vec::new();
    for node in tree.descendants(para)? {
        if tree.name(node)?.is_some() {
            flat.push(node);
        }
    }
    let from = flat
        .iter()
        .position(|&n| Some(n) == pieces[first].node)
        .ok_or_else(|| Error::Invalid("a run without a paragraph".to_string()))?;
    let to = flat
        .iter()
        .position(|&n| n == pieces[last].node.expect("a boundary text node"))
        .ok_or_else(|| Error::Invalid("a run without a paragraph".to_string()))?;
    for &node in &flat[from..=to] {
        if tree.is(node, Some(W), "r")?
            || tree.is(node, Some(W), "t")?
            || tree.is(node, Some(W), "tab")?
            || tree.is(node, Some(W), "rPr")?
            || tree.is(node, Some(W), "pPr")?
            // A tracked match may cross the author's own insertions:
            // the covered runs are wrapped where they stand.
            || (rev.is_some() && tree.is(node, Some(W), "ins")?)
        {
            continue;
        }
        // Formatting internals never obstruct: only the run's text is
        // replaced, and the properties stay.
        let mut under_rpr = false;
        let mut ancestor = tree.parent(node)?;
        while let Some(a) = ancestor {
            if a == para {
                break;
            }
            if tree
                .name(a)?
                .is_some_and(|n| n.namespace == Some(W) && n.local == "rPr")
            {
                under_rpr = true;
                break;
            }
            ancestor = tree.parent(a)?;
        }
        if under_rpr {
            continue;
        }
        let name = tree.name(node)?;
        let is_marker = name
            .as_ref()
            .is_some_and(|n| n.namespace == Some(W) && PASS_THROUGH.contains(&n.local));
        if !is_marker {
            let local = name.map(|n| n.local.to_string()).unwrap_or_default();
            return Err(Error::Invalid(format!(
                "cannot replace text that contains {}",
                obstruction_name(&local)
            )));
        }
    }
    Ok(Located { first, last })
}

/// What one apply step changed, enough to put it back. The log is
/// paragraph-local: every mutated node belongs to the paragraph but
/// created ones, which outlive the log only if the apply succeeds.
/// Replay allocates nothing, so rollback itself cannot fail on limits.
enum Undo {
    /// An element whose children were replaced, with the originals in
    /// order. Restoring detaches whatever is there and appends these.
    Children { node: NodeId, old: Vec<NodeId> },
    /// `xml:space` set on an existing node, with what it had.
    Space { node: NodeId, old: Option<String> },
    /// A node moved or detached, with where it was.
    Moved {
        node: NodeId,
        parent: NodeId,
        index: usize,
    },
    /// Text renamed to deleted text, with the qualified name and rename
    /// state it had, so rollback restores the original spelling.
    Renamed {
        node: NodeId,
        namespace: Option<String>,
        prefix: String,
        local: String,
        renamed: bool,
    },
    /// A node created during the apply, to detach on rollback.
    Created { node: NodeId },
}

/// Records where a node sits before the apply moves or detaches it.
fn record_move(tree: &Tree, undo: &mut Vec<Undo>, node: NodeId) -> Result<(), Error> {
    let parent = tree
        .parent(node)?
        .ok_or_else(|| Error::Invalid("a run without a paragraph".to_string()))?;
    let kids: Vec<NodeId> = tree.children(parent)?.collect();
    let index = kids
        .iter()
        .position(|&k| k == node)
        .ok_or_else(|| Error::Invalid("a run without a paragraph".to_string()))?;
    undo.push(Undo::Moved {
        node,
        parent,
        index,
    });
    Ok(())
}

/// Puts back every step in reverse: original children, names and
/// properties return, moved nodes go home, and created subtrees are
/// detached. Truncating the arena then drops them for good and restores
/// the node budget; restoring the recorded flags keeps the serializer
/// from rewriting what the edit never touched — including earlier
/// paragraphs' successful edits, whose dirt stays dirty. The edits
/// counter stays bumped so cached views recompute rather than trust
/// handles from the rolled-back attempt.
fn rollback(
    tree: &mut Tree,
    undo: Vec<Undo>,
    checkpoint: usize,
    flags: &[u8],
) -> Result<(), Error> {
    for op in undo.into_iter().rev() {
        match op {
            Undo::Children { node, old } => {
                let current: Vec<NodeId> = tree.children(node)?.collect();
                for kid in current {
                    tree.detach(kid)?;
                }
                for kid in old {
                    tree.append(node, kid)?;
                }
            }
            Undo::Space { node, old } => match old {
                Some(value) => tree.set_attribute(node, Some(XML_NS), "xml:space", &value)?,
                None => {
                    let _ = tree.remove_attribute(node, Some(XML_NS), "space")?;
                }
            },
            Undo::Moved {
                node,
                parent,
                index,
            } => {
                tree.detach(node)?;
                tree.insert(parent, index, node)?;
            }
            Undo::Renamed {
                node,
                namespace,
                prefix,
                local,
                renamed,
            } => tree.restore_name(node, namespace.as_deref(), &prefix, &local, renamed)?,
            Undo::Created { node } => {
                if tree.parent(node)?.is_some() {
                    tree.detach(node)?;
                }
            }
        }
    }
    tree.truncate(checkpoint);
    tree.restore_flags(flags);
    Ok(())
}

/// Applies one match: splits the boundary text nodes, clears what the
/// match covers, and writes the replacement into its first run. With a
/// tracking author, the covered runs are wrapped in a deletion instead
/// of detached, and the replacement goes in an insertion after it.
///
/// Walks the paragraph afresh so every node and offset is current. The
/// field seed cannot move: an edit never touches a marker outside the
/// paragraph.
///
/// Every mutation is recorded, so a failure puts the paragraph back:
/// original nodes return, created ones are detached, and the arena is
/// truncated to the checkpoint, which restores the node budget too.
#[allow(clippy::too_many_arguments)]
fn apply_match(
    doc: &mut Document,
    part: &str,
    scope: NodeId,
    seed: i32,
    para: NodeId,
    start: usize,
    len: usize,
    with: &str,
    rev: Option<&Track>,
    opts: &ReplaceOptions,
    ids: &mut Option<Ids>,
    undo: &mut Vec<Undo>,
) -> Result<(), Error> {
    let tree = doc.xml(part)?;
    let (pieces, offsets, _) = pieces_of(tree, scope, seed, para, rev, opts)?;
    let located = locate(tree, scope, para, &pieces, &offsets, start, len, rev)?;
    let end = start + len;
    // Split the boundary text nodes so the covered ones hold exactly
    // the match. The boundaries are always text: a match holds no tabs.
    let mut covered: Vec<NodeId> = Vec::new();
    if located.first == located.last {
        let mut node = text_node(&pieces[located.first])?;
        let text = pieces[located.first].text.clone();
        let head = start - offsets[located.first];
        if head > 0 {
            node = split_text(tree, node, &text, head, undo)?;
        }
        // The node starts exactly at the match; split off what follows it.
        let rest = text[head.min(text.len())..].to_string();
        if len < rest.len() {
            split_text(tree, node, &rest, len, undo)?;
        }
        covered.push(node);
    } else {
        let mut first_node = text_node(&pieces[located.first])?;
        let head = start - offsets[located.first];
        if head > 0 {
            let text = pieces[located.first].text.clone();
            first_node = split_text(tree, first_node, &text, head, undo)?;
        }
        covered.push(first_node);
        for piece in &pieces[located.first + 1..located.last] {
            covered.push(text_node(piece)?);
        }
        let last_node = text_node(&pieces[located.last])?;
        let tail = end - offsets[located.last];
        if tail < pieces[located.last].text.len() {
            let text = pieces[located.last].text.clone();
            split_text(tree, last_node, &text, tail, undo)?;
        }
        covered.push(last_node);
    }
    match rev {
        None => {
            // The replacement goes where the match began; the rest goes away.
            if !with.is_empty() {
                let new: Vec<NodeId> = tree
                    .parse_fragment(&run_text(with), &[("w", W)])?
                    .into_iter()
                    .collect();
                for &node in &new {
                    undo.push(Undo::Created { node });
                }
                for node in new {
                    tree.insert_before(covered[0], node)?;
                }
            }
            for node in covered {
                record_move(tree, undo, node)?;
                tree.detach(node)?;
            }
        }
        Some(rev) => {
            let ids = ids.as_mut().expect("revision ids with a tracking author");
            apply_tracked(tree, &covered, with, rev, ids, undo)?
        }
    }
    Ok(())
}

/// The runs holding covered text nodes, in document order.
fn covered_runs(tree: &Tree, covered: &[NodeId]) -> Result<Vec<NodeId>, Error> {
    let mut runs: Vec<NodeId> = Vec::new();
    for &node in covered {
        let mut run = tree.parent(node)?;
        while let Some(r) = run {
            if tree.is(r, Some(W), "r")? {
                break;
            }
            run = tree.parent(r)?;
        }
        let Some(run) = run else {
            return Err(Error::Invalid("a run without a paragraph".to_string()));
        };
        if runs.last() != Some(&run) {
            runs.push(run);
        }
    }
    Ok(runs)
}

/// Gives every revision mark in a copied properties element a fresh
/// id: the mark records the same change on a new run, so it needs its
/// own identity rather than sharing the original's.
fn fresh_revision_ids(tree: &mut Tree, rpr: NodeId, ids: &mut Ids) -> Result<(), Error> {
    let mut marks: Vec<NodeId> = Vec::new();
    for node in tree.descendants(rpr)? {
        if tree.name(node)?.is_some_and(|n| {
            n.namespace == Some(W)
                && matches!(n.local, "ins" | "del" | "moveFrom" | "moveTo" | "rPrChange")
        }) && tree.attribute(node, Some(W), "id")?.is_some()
        {
            marks.push(node);
        }
    }
    for mark in marks {
        tree.set_attribute(mark, Some(W), "w:id", &ids.revision().to_string())?;
    }
    Ok(())
}

/// Splits a run before a child node: the run keeps the children ahead
/// of it, and a twin with copied properties takes the node and what
/// follows it. Markers keep their side of the split.
fn split_run_before(
    tree: &mut Tree,
    run: NodeId,
    node: NodeId,
    ids: &mut Ids,
    undo: &mut Vec<Undo>,
) -> Result<NodeId, Error> {
    let twin = tree.create_element(Some(W), "w:r")?;
    undo.push(Undo::Created { node: twin });
    if let Some(rpr) = tree.child(run, Some(W), "rPr")? {
        let twin_props = copy_element(tree, rpr)?;
        undo.push(Undo::Created { node: twin_props });
        tree.append(twin, twin_props)?;
        fresh_revision_ids(tree, twin_props, ids)?;
    }
    tree.insert_after(run, twin)?;
    // Every moved child sits at the split point when it moves: earlier
    // moves shift the rest down into the same slot.
    let at = tree
        .children(run)?
        .position(|k| k == node)
        .ok_or_else(|| Error::Invalid("a run without a paragraph".to_string()))?;
    let kids: Vec<NodeId> = tree.children(run)?.collect();
    let mut started = false;
    for child in kids {
        if child == node {
            started = true;
        }
        if started {
            undo.push(Undo::Moved {
                node: child,
                parent: run,
                index: at,
            });
            tree.append(twin, child)?;
        }
    }
    Ok(twin)
}

/// Applies one tracked match: isolates the covered runs, wraps them in
/// a deletion, and writes the replacement into an insertion after it.
/// Runs keep their properties; a run inside the author's own insertion
/// stays where it is, so the deletion nests like Word nests it.
fn apply_tracked(
    tree: &mut Tree,
    covered: &[NodeId],
    with: &str,
    rev: &Track,
    ids: &mut Ids,
    undo: &mut Vec<Undo>,
) -> Result<(), Error> {
    // Isolate the covered runs: split the boundary runs at the edges of
    // the match so every covered run holds exactly matched text.
    let mut runs = covered_runs(tree, covered)?;
    let first_run = runs[0];
    let kids: Vec<NodeId> = tree.elements(first_run)?.collect();
    let first_at = kids
        .iter()
        .position(|&k| k == covered[0])
        .expect("covered text in its run");
    let content_at = kids
        .iter()
        .position(|&k| !tree.is(k, Some(W), "rPr").unwrap_or(false))
        .unwrap_or(kids.len());
    if first_at > content_at {
        split_run_before(tree, first_run, covered[0], ids, undo)?;
        runs = covered_runs(tree, covered)?;
    }
    let last_run = *runs.last().expect("a covered run");
    let kids: Vec<NodeId> = tree.elements(last_run)?.collect();
    let last_at = kids
        .iter()
        .position(|&k| k == covered[covered.len() - 1])
        .expect("covered text in its run");
    if last_at + 1 < kids.len() {
        split_run_before(tree, last_run, kids[last_at + 1], ids, undo)?;
        runs = covered_runs(tree, covered)?;
    }
    // Wrap each run group in a deletion where it stands. Runs that
    // share a parent with nothing between them go in one deletion, so
    // rejecting one puts every run back exactly where it stood. Range
    // markers travel with their runs, and paragraph-level markers stay
    // put.
    let mut first_del = None;
    let mut group: Vec<NodeId> = Vec::new();
    let mut kids: Vec<NodeId> = Vec::new();
    for &run in &runs {
        let parent = tree
            .parent(run)?
            .ok_or_else(|| Error::Invalid("a run without a paragraph".to_string()))?;
        let continues = match group.last() {
            None => true,
            Some(_) => {
                // Same parent, and nothing between the runs: the group's
                // children list is walked once per parent.
                let same = tree.parent(group[0])? == Some(parent);
                same && {
                    if kids.is_empty() {
                        kids = tree.children(parent)?.collect();
                    }
                    adjacent_positions(&kids, group[group.len() - 1], run)
                }
            }
        };
        if !continues {
            let del = wrap_deletion(tree, &group, rev, ids, undo)?;
            first_del = first_del.or(Some(del));
            group.clear();
            kids.clear();
        }
        group.push(run);
    }
    if !group.is_empty() {
        let del = wrap_deletion(tree, &group, rev, ids, undo)?;
        first_del = first_del.or(Some(del));
    }
    // The replacement goes in an insertion after the first deletion.
    if !with.is_empty() {
        let Some(del) = first_del else {
            return Err(Error::Invalid("a match without a paragraph".to_string()));
        };
        let ins = tree.create_element(Some(W), "w:ins")?;
        undo.push(Undo::Created { node: ins });
        set_revision(tree, ins, rev, ids)?;
        let run = tree.create_element(Some(W), "w:r")?;
        undo.push(Undo::Created { node: run });
        if let Some(rpr) = tree.child(runs[0], Some(W), "rPr")? {
            let run_props = copy_element(tree, rpr)?;
            undo.push(Undo::Created { node: run_props });
            tree.append(run, run_props)?;
            fresh_revision_ids(tree, run_props, ids)?;
        }
        for node in tree.parse_fragment(&run_text(with), &[("w", W)])? {
            undo.push(Undo::Created { node });
            tree.append(run, node)?;
        }
        tree.append(ins, run)?;
        tree.insert_after(del, ins)?;
    }
    Ok(())
}

/// Whether one child comes right after another with nothing between
/// them: runs, text, comments and processing instructions all hold a
/// deletion group apart.
fn adjacent_positions(kids: &[NodeId], first: NodeId, second: NodeId) -> bool {
    match (
        kids.iter().position(|&k| k == first),
        kids.iter().position(|&k| k == second),
    ) {
        (Some(a), Some(b)) => b == a + 1,
        _ => false,
    }
}

/// Wraps runs in a deletion where they stand and renames their text to
/// deleted text, returning the deletion. The runs share one parent
/// with nothing between them.
fn wrap_deletion(
    tree: &mut Tree,
    runs: &[NodeId],
    rev: &Track,
    ids: &mut Ids,
    undo: &mut Vec<Undo>,
) -> Result<NodeId, Error> {
    let del = tree.create_element(Some(W), "w:del")?;
    undo.push(Undo::Created { node: del });
    set_revision(tree, del, rev, ids)?;
    tree.insert_before(runs[0], del)?;
    for &run in runs {
        // Deleted text reads back as deleted text.
        let mut texts: Vec<NodeId> = Vec::new();
        for node in tree.descendants(run)? {
            if tree.is(node, Some(W), "t")? {
                texts.push(node);
            }
        }
        for text in texts {
            let (namespace, prefix, local, renamed) = tree.saved_name(text)?;
            undo.push(Undo::Renamed {
                node: text,
                namespace,
                prefix,
                local,
                renamed,
            });
            tree.set_name(text, Some(W), "w:delText")?;
        }
        record_move(tree, undo, run)?;
        tree.append(del, run)?;
    }
    Ok(del)
}

/// Stamps a revision element with a fresh id, the author and the date.
fn set_revision(tree: &mut Tree, node: NodeId, rev: &Track, ids: &mut Ids) -> Result<(), Error> {
    tree.set_attribute(node, Some(W), "w:id", &ids.revision().to_string())?;
    tree.set_attribute(node, Some(W), "w:author", &rev.author)?;
    tree.set_attribute(node, Some(W), "w:date", &rev.date)?;
    Ok(())
}

/// Accepts or rejects tracked revisions and reports how many records
/// settled.
///
/// Every story is walked: insertions, deletions, moves of text, row/cell/paragraph
/// marks, and property-change records (`rPrChange`, `pPrChange`, `sectPrChange`,
/// `tblPrChange`, `tblPrExChange`, `trPrChange`, `tcPrChange`, `tblGridChange`,
/// `numberingChange`) that belong to `author` — or to anyone, when no author is
/// given — are accepted or rejected. Accepting unwraps an insertion, removes a
/// deletion, and removes property-change records while keeping the new properties;
/// rejecting removes an insertion, unwraps a deletion (turning deleted text back
/// into text), and restores the previous properties from property-change records.
/// Accepting a move keeps the destination text and removes the source; rejecting
/// keeps the source and removes the destination, with the range markers going
/// either way. Moves pair by range name, as Word writes them: each side is a
/// start/end marker pair sharing an id, and the records sit inside the ranges.
/// A move without a complete paired range stays.
/// A record inside another settles with the outer one first: dropping
/// the outer record drops what it holds.
pub fn settle(doc: &mut Document, accept: bool, author: Option<&str>) -> Result<usize, Error> {
    let stories = place::stories(doc)?;
    let mut settled = 0usize;
    for (part, _) in &stories {
        let tree = doc.xml(part)?;
        let root = tree.root_element();
        let kids: Vec<NodeId> = tree.children(root)?.collect();
        for kid in kids {
            settle_node(tree, root, kid, accept, author, &mut settled)?;
        }
        settle_marks(tree, root, accept, author, &mut settled)?;
        settle_property_changes(tree, root, accept, author, &mut settled)?;
    }
    Ok(settled)
}

/// Settles the marks on table rows, cells and paragraph marks, after the
/// text.
///
/// A mark may carry an insertion and a deletion at once, often by two
/// authors: a paragraph or row that one author inserted and another
/// deleted before the first change was accepted. Every record on a mark
/// settles together, so the order does not matter; the outcome is what
/// Word gives. The mark goes if an insertion on it is rejected or a
/// deletion on it is accepted, and with it every record it carries;
/// otherwise the settled records go and the mark stays with the rest.
/// With an author, only that author's records settle, under the same
/// rule: accepting another author's deletion of your insertion takes
/// the mark away, rejecting it leaves your insertion.
///
/// A row whose mark goes is removed, and a table left without rows goes
/// with it; a cell whose mark goes is removed, and a row left without
/// cells goes. A paragraph mark that goes joins its paragraph to the next
/// one, as in Word: before a table, to the first paragraph of its first
/// cell. The last paragraph of a container goes when nothing is left in
/// it and the container has another.
fn settle_marks(
    tree: &mut Tree,
    root: NodeId,
    accept: bool,
    author: Option<&str>,
    settled: &mut usize,
) -> Result<(), Error> {
    let rows: Vec<NodeId> = tree
        .descendants(root)?
        .filter(|&n| tree.is(n, Some(W), "tr").unwrap_or(false))
        .collect();
    for row in rows {
        if !attached(tree, root, row)? {
            continue;
        }
        let Some(pr) = tree.child(row, Some(W), "trPr")? else {
            continue;
        };
        if !settle_mark(tree, pr, ("ins", "del"), accept, author, settled)? {
            continue;
        }
        let table = tree.parent(row)?;
        tree.detach(row)?;
        if let Some(table) = table
            && tree.child(table, Some(W), "tr")?.is_none()
        {
            tree.detach(table)?;
        }
    }
    let cells: Vec<NodeId> = tree
        .descendants(root)?
        .filter(|&n| tree.is(n, Some(W), "tc").unwrap_or(false))
        .collect();
    for cell in cells {
        if !attached(tree, root, cell)? {
            continue;
        }
        let Some(pr) = tree.child(cell, Some(W), "tcPr")? else {
            continue;
        };
        if !settle_mark(tree, pr, ("cellIns", "cellDel"), accept, author, settled)? {
            continue;
        }
        let row = tree.parent(cell)?;
        tree.detach(cell)?;
        if let Some(row) = row
            && tree.child(row, Some(W), "tc")?.is_none()
        {
            let table = tree.parent(row)?;
            tree.detach(row)?;
            if let Some(table) = table
                && tree.child(table, Some(W), "tr")?.is_none()
            {
                tree.detach(table)?;
            }
        }
    }
    let paragraphs: Vec<NodeId> = tree
        .descendants(root)?
        .filter(|&n| tree.is(n, Some(W), "p").unwrap_or(false))
        .collect();
    for p in paragraphs {
        if !attached(tree, root, p)? {
            continue;
        }
        let Some(ppr) = tree.child(p, Some(W), "pPr")? else {
            continue;
        };
        let Some(rpr) = tree.child(ppr, Some(W), "rPr")? else {
            continue;
        };
        if !settle_mark(tree, rpr, ("ins", "del"), accept, author, settled)? {
            continue;
        }
        // The mark goes: what the paragraph holds joins the next one.
        let next = next_paragraph(tree, p)?;
        let held: Vec<NodeId> = tree
            .children(p)?
            .filter(|&c| !tree.is(c, Some(W), "pPr").unwrap_or(false))
            .collect();
        match next {
            Some(next) => {
                let anchor = match tree.child(next, Some(W), "pPr")? {
                    Some(npr) => tree.children(next)?.skip_while(|&c| c != npr).nth(1),
                    None => tree.children(next)?.next(),
                };
                for c in held {
                    match anchor {
                        Some(a) => tree.insert_before(a, c)?,
                        None => tree.append(next, c)?,
                    }
                }
                tree.detach(p)?;
            }
            // The last paragraph of its container keeps its place unless
            // nothing is left in it and the container has another.
            None => {
                let parent = tree.parent(p)?;
                let others = match parent {
                    Some(par) => tree
                        .elements(par)?
                        .filter(|&c| c != p && tree.is(c, Some(W), "p").unwrap_or(false))
                        .count(),
                    None => 0,
                };
                let in_body = match parent {
                    Some(par) => tree.is(par, Some(W), "body")?,
                    None => false,
                };
                let has_content = held.iter().any(|&c| {
                    !tree.name(c).ok().flatten().is_some_and(|n| {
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
                    })
                });
                if !has_content && (in_body || others > 0) {
                    tree.detach(p)?;
                    drop_emptied(tree, parent)?;
                }
            }
        }
    }
    Ok(())
}

/// Settles every record on one mark's properties `pr`, whose insertion
/// and deletion elements are named `names`, and says whether the mark
/// goes. The records settled leave the properties; when the mark goes,
/// all of them do.
fn settle_mark(
    tree: &mut Tree,
    pr: NodeId,
    names: (&str, &str),
    accept: bool,
    author: Option<&str>,
    settled: &mut usize,
) -> Result<bool, Error> {
    let mut records = Vec::new();
    for c in tree.elements(pr)? {
        let inserted = if tree.is(c, Some(W), names.0)? {
            true
        } else if tree.is(c, Some(W), names.1)? {
            false
        } else {
            continue;
        };
        let mine = match author {
            None => true,
            Some(want) => revision_author(tree, c)?.as_deref() == Some(want),
        };
        records.push((c, inserted, mine));
    }
    let chosen = records.iter().filter(|r| r.2).count();
    if chosen == 0 {
        return Ok(false);
    }
    *settled += chosen;
    let goes = records
        .iter()
        .any(|&(_, inserted, mine)| mine && inserted != accept);
    for (rec, _, mine) in records {
        if mine || goes {
            tree.detach(rec)?;
        }
    }
    Ok(goes)
}

/// Whether a mark's properties record a deletion already: a mark that is
/// deleted is not deleted again.
fn deleted_already(tree: &Tree, pr: NodeId) -> Result<bool, Error> {
    Ok(tree.child(pr, Some(W), "del")?.is_some())
}

/// The paragraph that a paragraph joins when its mark goes: the next one
/// in the same container or, when a table follows, the first paragraph of
/// its first cell, as Word joins them.
fn next_paragraph(tree: &Tree, p: NodeId) -> Result<Option<NodeId>, Error> {
    let Some(parent) = tree.parent(p)? else {
        return Ok(None);
    };
    let mut next = tree.elements(parent)?.skip_while(|&c| c != p).nth(1);
    while let Some(n) = next {
        if tree.is(n, Some(W), "p")? {
            return Ok(Some(n));
        }
        if !tree.is(n, Some(W), "tbl")? {
            return Ok(None);
        }
        // The table's first row, its first cell, its first block.
        let row = tree.child(n, Some(W), "tr")?;
        let cell = match row {
            Some(r) => tree.child(r, Some(W), "tc")?,
            None => None,
        };
        next = match cell {
            Some(c) => tree
                .elements(c)?
                .find(|&b| !tree.is(b, Some(W), "tcPr").unwrap_or(true)),
            None => None,
        };
    }
    Ok(None)
}

/// Marks a block as deleted by a tracked change, as Word does when a
/// block is deleted with changes tracked: its runs in `w:del` with their
/// text as deleted text, the runs of equations and every paragraph mark
/// flagged deleted, and every row of a table too. Accepting the deletion
/// removes the block; rejecting it gives it back as it was.
pub(crate) fn mark_deleted(
    tree: &mut Tree,
    block: NodeId,
    rev: &Track,
    ids: &mut Ids,
) -> Result<(), Error> {
    let name = tree
        .name(block)?
        .map(|n| (n.namespace == Some(W), n.local.to_string()));
    match name {
        Some((true, local)) if local == "p" || local == "tbl" || local == "sdt" => {}
        Some((_, local)) => {
            return Err(Error::Unsupported(format!(
                "a tracked replacement of a {local} element"
            )));
        }
        None => return Err(Error::Unsupported("a tracked replacement of text".into())),
    }
    let all: Vec<NodeId> = std::iter::once(block)
        .chain(tree.descendants(block)?)
        .collect();
    for n in &all {
        if tree.is(*n, Some(W), "tr")? {
            let pr = match tree.child(*n, Some(W), "trPr")? {
                Some(pr) => pr,
                None => {
                    let pr = tree.create_element(Some(W), "w:trPr")?;
                    match tree.child(*n, Some(W), "tblPrEx")? {
                        Some(ex) => tree.insert_after(ex, pr)?,
                        None => tree.insert(*n, 0, pr)?,
                    }
                    pr
                }
            };
            if deleted_already(tree, pr)? {
                continue;
            }
            let del = tree.create_element(Some(W), "w:del")?;
            set_revision(tree, del, rev, ids)?;
            match tree.child(pr, Some(W), "trPrChange")? {
                Some(change) => tree.insert_before(change, del)?,
                None => tree.append(pr, del)?,
            }
        }
    }
    for n in &all {
        if tree.is(*n, Some(W), "p")? {
            delete_paragraph(tree, *n, rev, ids)?;
        }
    }
    Ok(())
}

/// One paragraph's runs and mark as deleted.
fn delete_paragraph(tree: &mut Tree, p: NodeId, rev: &Track, ids: &mut Ids) -> Result<(), Error> {
    // Runs of this paragraph, not of a text box or a nested paragraph,
    // and not deleted already.
    let mut runs = Vec::new();
    let mut math = Vec::new();
    for n in tree.descendants(p)? {
        let Some(name) = tree.name(n)? else { continue };
        let is_run = name.namespace == Some(W) && name.local == "r";
        let is_math_run = name.namespace == Some(M_NS) && name.local == "oMath";
        if !is_run && !is_math_run {
            continue;
        }
        let mut owned = true;
        let mut up = tree.parent(n)?;
        while let Some(a) = up {
            if a == p {
                break;
            }
            if let Some(an) = tree.name(a)? {
                let local = an.local;
                if (an.namespace == Some(W)
                    && matches!(
                        local,
                        "del" | "moveFrom" | "p" | "txbxContent" | "drawing" | "pict" | "r"
                    ))
                    || local == "AlternateContent"
                {
                    owned = false;
                    break;
                }
            }
            up = tree.parent(a)?;
        }
        if owned {
            if is_run { runs.push(n) } else { math.push(n) }
        }
    }
    for run in runs {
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
        let del = tree.create_element(Some(W), "w:del")?;
        set_revision(tree, del, rev, ids)?;
        tree.insert_before(run, del)?;
        tree.append(del, run)?;
    }
    for math in math {
        // Inside an equation a deletion holds math elements.
        let parts: Vec<NodeId> = tree.elements(math)?.collect();
        for part in parts {
            let del = tree.create_element(Some(W), "w:del")?;
            set_revision(tree, del, rev, ids)?;
            tree.insert_before(part, del)?;
            tree.append(del, part)?;
        }
    }
    // The paragraph mark.
    let ppr = match tree.child(p, Some(W), "pPr")? {
        Some(pr) => pr,
        None => {
            let pr = tree.create_element(Some(W), "w:pPr")?;
            tree.insert(p, 0, pr)?;
            pr
        }
    };
    let rpr = match tree.child(ppr, Some(W), "rPr")? {
        Some(r) => r,
        None => {
            let r = tree.create_element(Some(W), "w:rPr")?;
            let after: Option<NodeId> = tree.elements(ppr)?.find(|&c| {
                tree.is(c, Some(W), "sectPr").unwrap_or(false)
                    || tree.is(c, Some(W), "pPrChange").unwrap_or(false)
            });
            match after {
                Some(a) => tree.insert_before(a, r)?,
                None => tree.append(ppr, r)?,
            }
            r
        }
    };
    if deleted_already(tree, rpr)? {
        return Ok(());
    }
    let del = tree.create_element(Some(W), "w:del")?;
    set_revision(tree, del, rev, ids)?;
    match tree.child(rpr, Some(W), "ins")? {
        Some(ins) => tree.insert_after(ins, del)?,
        None => tree.insert(rpr, 0, del)?,
    }
    Ok(())
}

/// Settles property-change revision records (`rPrChange`, `pPrChange`,
/// `sectPrChange`, `tblPrChange`, `tblPrExChange`, `trPrChange`, `tcPrChange`,
/// `tblGridChange`, `numberingChange`) in a story tree.
///
/// Accepting removes the `*Change` record and keeps the current properties.
/// Rejecting restores the previous properties carried inside the `*Change`
/// record and removes the record.
fn settle_property_changes(
    tree: &mut Tree,
    root: NodeId,
    accept: bool,
    author: Option<&str>,
    settled: &mut usize,
) -> Result<(), Error> {
    let mut changes: Vec<NodeId> = tree
        .descendants(root)?
        .filter(|&n| {
            tree.name(n).ok().flatten().is_some_and(|name| {
                name.namespace == Some(W)
                    && matches!(
                        name.local,
                        "rPrChange"
                            | "pPrChange"
                            | "sectPrChange"
                            | "tblPrChange"
                            | "tblPrExChange"
                            | "trPrChange"
                            | "tcPrChange"
                            | "tblGridChange"
                            | "numberingChange"
                    )
            })
        })
        .collect();
    // Settle inner changes (e.g. `pPr/rPr/rPrChange` and `pPr/sectPr/sectPrChange`)
    // before outer changes (`pPr/pPrChange`).
    changes.reverse();

    for change in changes {
        if !attached(tree, root, change)? {
            continue;
        }
        let Some(cname) = tree.name(change)? else {
            continue;
        };
        let local = cname.local;
        if local == "tblGridChange" {
            if author.is_some() {
                continue;
            }
        } else if let Some(want) = author
            && revision_author(tree, change)?.as_deref() != Some(want)
        {
            continue;
        }

        if local == "numberingChange" {
            tree.detach(change)?;
            *settled += 1;
            continue;
        }

        let Some(parent) = tree.parent(change)? else {
            continue;
        };
        let (expected_parent, inner_name, keep_locals, drop_if_empty): (&str, &str, &[&str], bool) =
            match local {
                "rPrChange" => ("rPr", "rPr", &["ins", "del", "moveFrom", "moveTo"], true),
                "pPrChange" => ("pPr", "pPr", &["rPr", "sectPr"], true),
                "sectPrChange" => (
                    "sectPr",
                    "sectPr",
                    &["headerReference", "footerReference"],
                    false,
                ),
                "tblPrChange" => ("tblPr", "tblPr", &[], false),
                "tblPrExChange" => ("tblPrEx", "tblPrEx", &[], false),
                "trPrChange" => ("trPr", "trPr", &["ins", "del"], false),
                "tcPrChange" => ("tcPr", "tcPr", &["cellIns", "cellDel", "cellMerge"], false),
                "tblGridChange" => ("tblGrid", "tblGrid", &[], false),
                _ => continue,
            };
        if !tree.is(parent, Some(W), expected_parent)? {
            continue;
        }

        if !accept {
            let keep_at_start = matches!(local, "rPrChange" | "sectPrChange");
            let existing: Vec<NodeId> = tree.elements(parent)?.collect();
            let mut to_detach = Vec::new();
            let mut first_trailing_keep: Option<NodeId> = None;
            for c in existing {
                if c == change {
                    continue;
                }
                let is_kept = tree
                    .name(c)?
                    .is_some_and(|n| n.namespace == Some(W) && keep_locals.contains(&n.local));
                if is_kept {
                    if !keep_at_start && first_trailing_keep.is_none() {
                        first_trailing_keep = Some(c);
                    }
                } else {
                    to_detach.push(c);
                }
            }
            for c in to_detach {
                tree.detach(c)?;
            }
            if let Some(inner) = tree.child(change, Some(W), inner_name)? {
                let restored: Vec<NodeId> = tree.elements(inner)?.collect();
                let anchor = first_trailing_keep.unwrap_or(change);
                for c in restored {
                    tree.insert_before(anchor, c)?;
                }
            }
        }

        tree.detach(change)?;
        *settled += 1;

        if drop_if_empty && tree.elements(parent)?.next().is_none() {
            tree.detach(parent)?;
        }
    }
    Ok(())
}

/// Settles one node and, when it survives unwrapped, what it holds.
/// Nodes detached by an earlier settlement in the same walk — reached
/// through a child list collected before they moved — are left alone.
fn settle_node(
    tree: &mut Tree,
    root: NodeId,
    node: NodeId,
    accept: bool,
    author: Option<&str>,
    settled: &mut usize,
) -> Result<(), Error> {
    if node != root && !attached(tree, root, node)? {
        return Ok(());
    }
    let Some(name) = tree.name(node)? else {
        return Ok(());
    };
    if name.namespace != Some(W) {
        return settle_children(tree, root, node, accept, author, settled);
    }
    // Property records stay: only text revisions settle, and paragraph
    // marks with them are left for a later slice.
    if name.local.ends_with("Pr") {
        return Ok(());
    }
    if name.local == "moveFrom" {
        return settle_move(tree, root, node, accept, author, settled);
    }
    if name.local == "moveTo" {
        // The source side settles the pair; a destination reached on its
        // own only settles what it holds.
        return settle_children(tree, root, node, accept, author, settled);
    }
    if matches!(name.local, "ins" | "del") {
        // An empty or missing author never matches a named filter, as in
        // foreign-revision detection; without a filter everything settles.
        let mine = match &author {
            None => true,
            Some(want) => revision_author(tree, node)?.as_deref() == Some(*want),
        };
        if !mine {
            return settle_children(tree, root, node, accept, author, settled);
        }
        if name.local == "ins" && accept || name.local == "del" && !accept {
            // Unwrap: the content stays, the record goes.
            if name.local == "del" {
                restore_deleted(tree, node)?;
            }
            let moved: Vec<NodeId> = tree.children(node)?.collect();
            for child in &moved {
                tree.insert_before(node, *child)?;
            }
            tree.detach(node)?;
            for child in moved {
                settle_node(tree, root, child, accept, author, settled)?;
            }
            *settled += 1;
            return Ok(());
        }
        // Drop: the content goes with the record, and a hyperlink or a
        // field left with nothing in it goes too.
        let parent = tree.parent(node)?;
        tree.detach(node)?;
        *settled += 1;
        drop_emptied(tree, parent)?;
        return Ok(());
    }
    settle_children(tree, root, node, accept, author, settled)
}

/// Drops a hyperlink, a field, an equation or another author's insertion
/// or deletion that a settlement left with nothing in it, and an equation
/// paragraph left without equations: accepting a deletion of text that
/// another author inserted removes the insertion with it, as in Word.
fn drop_emptied(tree: &mut Tree, mut node: Option<NodeId>) -> Result<(), Error> {
    while let Some(n) = node {
        if tree.is(n, Some(W), "sdtContent")? && tree.elements(n)?.next().is_none() {
            let parent = tree.parent(n)?;
            if let Some(sdt) = parent
                && tree.is(sdt, Some(W), "sdt")?
            {
                node = tree.parent(sdt)?;
                tree.detach(sdt)?;
                continue;
            }
        }
        let empty_container = (["hyperlink", "fldSimple", "smartTag", "ins", "del"]
            .iter()
            .any(|l| tree.is(n, Some(W), l).unwrap_or(false))
            || tree.is(n, Some(M_NS), "oMath")?)
            && tree.elements(n)?.next().is_none();
        let empty_para = tree.is(n, Some(M_NS), "oMathPara")?
            && tree
                .elements(n)?
                .all(|c| !tree.is(c, Some(M_NS), "oMath").unwrap_or(false));
        if !(empty_container || empty_para) {
            return Ok(());
        }
        node = tree.parent(n)?;
        tree.detach(n)?;
    }
    Ok(())
}

/// Settles the children of a node that itself stands.
fn settle_children(
    tree: &mut Tree,
    root: NodeId,
    node: NodeId,
    accept: bool,
    author: Option<&str>,
    settled: &mut usize,
) -> Result<(), Error> {
    let kids: Vec<NodeId> = tree.children(node)?.collect();
    for kid in kids {
        settle_node(tree, root, kid, accept, author, settled)?;
    }
    Ok(())
}

/// True when the node is attached under the root: its parent chain
/// reaches the root. Settle walks collect child lists up front, so a
/// node detached later in the walk is only ever reached stale.
fn attached(tree: &Tree, root: NodeId, node: NodeId) -> Result<bool, Error> {
    let mut current = node;
    loop {
        if current == root {
            return Ok(true);
        }
        match tree.parent(current)? {
            Some(parent) => current = parent,
            None => return Ok(false),
        }
    }
}

/// True when the node sits inside properties: an ancestor's name ends
/// in `Pr`. The traversal never settles those, so lookups must skip
/// them too.
fn inside_properties(tree: &Tree, mut node: NodeId) -> Result<bool, Error> {
    while let Some(parent) = tree.parent(node)? {
        let name = tree.name(parent)?;
        if name.is_some_and(|n| n.namespace == Some(W) && n.local.ends_with("Pr")) {
            return Ok(true);
        }
        node = parent;
    }
    Ok(false)
}

/// True when the range holds a move record the settlement leaves in
/// place: a move wrapper inside paragraph properties. Its range must
/// stay for the record to remain valid.
fn range_holds_property_move(
    tree: &Tree,
    order: &[NodeId],
    range: &MoveRange,
) -> Result<bool, Error> {
    for &n in &order[range.start + 1..range.end] {
        let name = tree.name(n)?;
        if !name.is_some_and(|n| n.namespace == Some(W) && matches!(n.local, "moveFrom" | "moveTo"))
        {
            continue;
        }
        if inside_properties(tree, n)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// One side of a move: the start/end markers sharing an id, with the
/// start marker's name pairing it to the other side.
struct MoveRange {
    /// Whether this is the source side.
    from: bool,
    /// Document-order index of the start marker.
    start: usize,
    /// Document-order index of the end marker.
    end: usize,
    /// The range name.
    name: String,
    /// The range's markers, to detach on settlement.
    markers: [NodeId; 2],
}

/// Every complete move range in the part, in document order: a start
/// marker with a non-empty id and name, closed by an end marker of the
/// same side with the same id. Unmatched markers never pair, so a half
/// range cannot settle.
fn move_ranges(tree: &Tree, root: NodeId) -> Result<Vec<MoveRange>, Error> {
    use std::collections::HashMap;
    let order: Vec<NodeId> = tree.descendants(root)?.collect();
    let mut position: HashMap<NodeId, usize> = HashMap::new();
    for (index, node) in order.iter().enumerate() {
        position.insert(*node, index);
    }
    // Open starts: side, id, name and node.
    let mut open: Vec<(bool, String, String, NodeId)> = Vec::new();
    let mut ranges = Vec::new();
    for node in &order {
        let name = tree.name(*node)?;
        let Some(marker) = name.filter(|n| {
            n.namespace == Some(W)
                && matches!(
                    n.local,
                    "moveFromRangeStart"
                        | "moveFromRangeEnd"
                        | "moveToRangeStart"
                        | "moveToRangeEnd"
                )
        }) else {
            continue;
        };
        let from = marker.local.starts_with("moveFrom");
        let is_start = marker.local.ends_with("RangeStart");
        let id = tree
            .attribute(*node, Some(W), "id")?
            .map(|id| id.into_owned())
            .filter(|id| !id.is_empty());
        let Some(id) = id else { continue };
        if is_start {
            let name = tree
                .attribute(*node, Some(W), "name")?
                .map(|name| name.into_owned())
                .filter(|name| !name.is_empty());
            let Some(name) = name else { continue };
            open.push((from, id, name, *node));
        } else if let Some(at) = open
            .iter()
            .rposition(|(side, open_id, _, _)| *side == from && *open_id == id)
        {
            let (_, _, name, start) = open.remove(at);
            let start_at = position[&start];
            let end_at = position[node];
            if start_at < end_at {
                ranges.push(MoveRange {
                    from,
                    start: start_at,
                    end: end_at,
                    name,
                    markers: [start, *node],
                });
            }
        }
    }
    Ok(ranges)
}

/// Settles a move from its source record: the pair keeps one side and
/// drops the other. Accepting keeps the destination text; rejecting
/// restores the source text. The range markers go when the pair
/// settles whole, but stay when a paragraph-mark move record survives
/// inside either range. A source record without a complete paired
/// range stays, as does one belonging to another author — though what
/// they hold still settles.
fn settle_move(
    tree: &mut Tree,
    root: NodeId,
    node: NodeId,
    accept: bool,
    author: Option<&str>,
    settled: &mut usize,
) -> Result<(), Error> {
    let ranges = move_ranges(tree, root)?;
    let order: Vec<NodeId> = tree.descendants(root)?.collect();
    let position = order.iter().position(|&n| n == node);
    let Some(at) = position else {
        return settle_children(tree, root, node, accept, author, settled);
    };
    // The innermost source range holding the record.
    let source = ranges
        .iter()
        .filter(|range| range.from && range.start < at && at < range.end)
        .max_by_key(|range| range.start);
    let Some(source) = source else {
        return settle_children(tree, root, node, accept, author, settled);
    };
    // The first destination range with the source range's name.
    let dest = ranges
        .iter()
        .filter(|range| !range.from && range.name == source.name)
        .min_by_key(|range| range.start);
    let Some(dest) = dest else {
        return settle_children(tree, root, node, accept, author, settled);
    };
    // The destination record the range holds: the first moveTo the
    // traversal itself could settle, skipping paragraph-mark revisions
    // as it does.
    let mut wrapper = None;
    for &n in &order[dest.start + 1..dest.end] {
        let name = tree.name(n)?;
        if !name.is_some_and(|n| n.namespace == Some(W) && n.local == "moveTo") {
            continue;
        }
        if inside_properties(tree, n)? {
            continue;
        }
        wrapper = Some(n);
        break;
    }
    let Some(wrapper) = wrapper else {
        return settle_children(tree, root, node, accept, author, settled);
    };
    let mine = match &author {
        None => true,
        Some(want) => {
            revision_author(tree, node)?.as_deref() == Some(*want)
                || revision_author(tree, wrapper)?.as_deref() == Some(*want)
        }
    };
    if !mine {
        return settle_children(tree, root, node, accept, author, settled);
    }
    // The kept side unwraps where it stands and its children settle in
    // turn; the dropped side goes with its record. The ranges' markers
    // go when the pair settles whole, but stay when a paragraph-mark
    // move record survives inside either range, which needs its range
    // to remain valid.
    let keep = if accept { wrapper } else { node };
    let keep_markers = range_holds_property_move(tree, &order, source)?
        || range_holds_property_move(tree, &order, dest)?;
    let kept: Vec<NodeId> = tree.children(keep)?.collect();
    for child in &kept {
        tree.insert_before(keep, *child)?;
    }
    tree.detach(keep)?;
    if !keep_markers {
        for marker in source.markers.into_iter().chain(dest.markers) {
            tree.detach(marker)?;
        }
    }
    for child in kept {
        settle_node(tree, root, child, accept, author, settled)?;
    }
    let drop = if accept { node } else { wrapper };
    tree.detach(drop)?;
    *settled += 2;
    Ok(())
}

/// Turns deleted text back into text for a rejected deletion. Nested
/// deletions and moves keep their own records: settlement handles each
/// surviving revision separately.
fn restore_deleted(tree: &mut Tree, del: NodeId) -> Result<(), Error> {
    let kids: Vec<NodeId> = tree.children(del)?.collect();
    for kid in kids {
        restore_in(tree, kid)?;
    }
    Ok(())
}

/// Restores deleted text below one node, stopping at nested deletions
/// and moves.
fn restore_in(tree: &mut Tree, node: NodeId) -> Result<(), Error> {
    let name = tree.name(node)?;
    if name
        .is_some_and(|n| n.namespace == Some(W) && matches!(n.local, "del" | "moveFrom" | "moveTo"))
    {
        return Ok(());
    }
    if tree.is(node, Some(W), "delText")? {
        tree.set_name(node, Some(W), "w:t")?;
    } else if tree.is(node, Some(W), "delInstrText")? {
        tree.set_name(node, Some(W), "w:instrText")?;
    }
    let kids: Vec<NodeId> = tree.children(node)?.collect();
    for kid in kids {
        restore_in(tree, kid)?;
    }
    Ok(())
}

/// The text node of a piece, which is always text: a match holds no
/// tabs, so a tab boundary would mean the match itself is broken.
fn text_node(piece: &Piece) -> Result<NodeId, Error> {
    piece
        .node
        .ok_or_else(|| Error::Invalid("cannot replace text that contains a tab stop".to_string()))
}

/// Splits a text node after a byte offset, returning the node with the
/// tail. The offset falls strictly inside the text.
fn split_text(
    tree: &mut Tree,
    node: NodeId,
    text: &str,
    at: usize,
    undo: &mut Vec<Undo>,
) -> Result<NodeId, Error> {
    let (head, tail) = text.split_at(at);
    undo.push(Undo::Children {
        node,
        old: tree.children(node)?.collect(),
    });
    tree.set_text(node, head)?;
    if (head.starts_with(' ') || head.ends_with(' '))
        && tree.attribute(node, Some(XML_NS), "space")?.is_none()
    {
        undo.push(Undo::Space { node, old: None });
        tree.set_attribute(node, Some(XML_NS), "xml:space", "preserve")?;
    }
    let mut tail_node = None;
    for n in tree.parse_fragment("<w:t/>", &[("w", W)])? {
        tail_node = Some(n);
    }
    let tail_node =
        tail_node.ok_or_else(|| Error::Invalid("cannot split a text node".to_string()))?;
    undo.push(Undo::Created { node: tail_node });
    tree.set_text(tail_node, tail)?;
    if tail.starts_with(' ') || tail.ends_with(' ') {
        tree.set_attribute(tail_node, Some(XML_NS), "xml:space", "preserve")?;
    }
    tree.insert_after(node, tail_node)?;
    Ok(tail_node)
}
