//! The results of `SEQ` and `REF` fields after an insertion, and for a
//! whole-document update.
//!
//! One pass over the body in document order collects every field with the
//! text nodes of its result, and the text of every bookmark the pass
//! follows. Then:
//!
//! - each `SEQ` field gets its number in document order (`\r` resets,
//!   `\c` repeats, `\* ARABIC`, `ALPHABETIC`, `alphabetic`, `ROMAN` and
//!   `roman` format). Only fields from the first inserted node on are
//!   written; earlier ones keep their bytes. A sequence with a `\s` field
//!   (numbered again after each heading of a level) is left alone, which
//!   the whole-document pass numbers with heading restarts;
//! - each `REF` to a followed bookmark inside the insertion, and each `REF`
//!   outside it whose bookmark's text changed with the numbers, gets that
//!   text as its result. The bookmarks followed are the labels and Word's
//!   own hidden cross-reference bookmarks (`_Ref` and digits), whose text
//!   is read with the new numbers of the `SEQ` fields inside them. The
//!   whole-document pass follows every bookmark and rewrites every stale
//!   bare `REF`, repeating until forward references resolve.
//!
//! A field nested in another field's code (`{ IF { SEQ Table \c } > 0 …}`)
//! counts and gets its number like any other, written into the code as
//! Word writes it there; the field around it keeps its result, which only
//! the fields update computes.
//!
//! Text boxes, the `mc:Fallback` branch of alternate content and deleted
//! content are not walked: Word numbers a text box as a story of its own,
//! reads the branch it understands, and leaves deleted fields out.

use std::collections::{HashMap, HashSet};

use crate::view::{BlockKind, ComputedList, Style, StyleKind, Styles, format_number};
use crate::xml::{NodeId, Tree};
use crate::{Document, Error, ns};

use super::session::SessionState;

const W: &str = ns::W;
const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const M: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";

struct Field {
    code: String,
    /// The `w:t` of the result, without those of nested fields.
    texts: Vec<NodeId>,
    /// Separator nodes of the result (`w:tab`, line breaks): detached
    /// with the old text on a rewrite, so a second update cannot double
    /// them.
    seps: Vec<NodeId>,
    /// Where a run goes if the result has no text: before the end run of
    /// a complex field, into a simple field.
    end: Option<NodeId>,
    /// The end marker itself. Splits look it up where it is now: an
    /// earlier split in the same run may already have moved it.
    end_mark: Option<NodeId>,
    simple: Option<NodeId>,
    /// A complex field whose code and result are divided by a separator
    /// run. Without one the result has no readable text.
    separated: bool,
    /// The bookmarks enclosing the first cached `w:t`: where a rewrite
    /// of the result lands, so a cycle check can see what it touches.
    anchor: HashSet<String>,
    /// At or after the first inserted node.
    after: bool,
    /// Inside inserted content.
    inside: bool,
    /// Nested in another field's code, where its result is part of that
    /// code: never written.
    in_code: bool,
    /// The enclosing `w:p` element of this field, if any.
    para: Option<NodeId>,
    /// The cached result text, separators included.
    old: String,
}

enum Event {
    /// Text and which field's result holds it, if any. The flag marks
    /// the event that starts at the field's first retained `w:t`:
    /// separators and math text share the shape but never claim the
    /// in-place number projection.
    Text(String, Option<usize>, bool),
    FieldEnd(usize),
    Open(String, String),
    Close(String),
    /// A body paragraph with this outline level (1 to 9) was passed.
    Heading(u8),
}

struct Open {
    index: usize,
    in_result: bool,
}

/// Splits a field code into words; quoted words keep their spaces.
pub(crate) fn words(code: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quoted = false;
    for c in code.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn roman(mut n: u64, upper: bool) -> String {
    // Past a short result the count is absurd, so the number stays
    // Arabic rather than looping towards it: a hostile field code must
    // neither hang nor fill memory.
    if n > 100_000 {
        return n.to_string();
    }
    let table = [
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut s = String::new();
    for (v, r) in table {
        while n >= v {
            s.push_str(r);
            n -= v;
        }
    }
    if upper { s.to_uppercase() } else { s }
}

fn alpha(n: u64, upper: bool) -> String {
    // Word repeats the letter: a … z, aa … zz. Past a short result the
    // count is absurd, so the number stays Arabic rather than filling
    // memory: a hostile field code must not exhaust it.
    if n == 0 {
        return String::new();
    }
    if (n - 1) / 26 + 1 > 64 {
        return n.to_string();
    }
    let letter = (b'a' + ((n - 1) % 26) as u8) as char;
    let s: String = std::iter::repeat_n(letter, ((n - 1) / 26 + 1) as usize).collect();
    if upper { s.to_uppercase() } else { s }
}

fn format(n: u64, w: &[String]) -> String {
    let mut i = 0;
    while i < w.len() {
        if w[i] == "\\*"
            && let Some(fmt) = w.get(i + 1).map(String::as_str)
        {
            match fmt {
                "ALPHABETIC" => return alpha(n, true),
                "alphabetic" => return alpha(n, false),
                "ROMAN" => return roman(n, true),
                "roman" => return roman(n, false),
                _ if fmt.eq_ignore_ascii_case("ARABIC") => return n.to_string(),
                _ if fmt.eq_ignore_ascii_case("ORDINAL") => {
                    return format_number(n as i64, "ordinal");
                }
                _ if fmt.eq_ignore_ascii_case("CARDTEXT") => {
                    return format_number(n as i64, "cardinalText");
                }
                _ if fmt.eq_ignore_ascii_case("ORDTEXT") => {
                    return format_number(n as i64, "ordinalText");
                }
                _ => {}
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    n.to_string()
}

/// Applies `\* Upper`, `\* Lower`, `\* FirstCap`, `\* Caps` switches to a
/// field's text result.
fn apply_text_format(s: String, w: &[String]) -> String {
    let mut i = 0;
    while i < w.len() {
        if w[i] == "\\*"
            && let Some(fmt) = w.get(i + 1).map(String::as_str)
        {
            if fmt.eq_ignore_ascii_case("UPPER") {
                return s.to_uppercase();
            } else if fmt.eq_ignore_ascii_case("LOWER") {
                return s.to_lowercase();
            } else if fmt.eq_ignore_ascii_case("FIRSTCAP") {
                let mut c = s.chars();
                return match c.next() {
                    None => String::new(),
                    Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                };
            } else if fmt.eq_ignore_ascii_case("CAPS") {
                let mut out = String::with_capacity(s.len());
                let mut new_word = true;
                for ch in s.chars() {
                    if ch.is_whitespace() {
                        new_word = true;
                        out.push(ch);
                    } else if new_word {
                        new_word = false;
                        out.extend(ch.to_uppercase());
                    } else {
                        out.push(ch);
                    }
                }
                return out;
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    s
}

/// Strips non-delimiter text before the number when `\t` is given with
/// `\n`, `\r`, or `\w`.
fn suppress_non_delimiters(s: &str) -> String {
    if let Some(pos) = s.find(|c: char| c.is_ascii_digit()) {
        s[pos..].to_string()
    } else {
        s.to_string()
    }
}

/// The number a `SEQ` field shows, counting through `counters`, which are
/// keyed per sequence and restart level so mixed `\s` levels under one
/// name count independently. `emitted` remembers the last displayed
/// number per sequence, which is what `\c` repeats. `None` for anything
/// else, for hidden results, and for a restart outside levels 1 to 9
/// (or missing), which are never written.
fn seq_number(
    f: &Field,
    counters: &mut HashMap<(String, Option<u64>), u64>,
    emitted: &mut HashMap<String, u64>,
) -> Option<String> {
    let w = words(&f.code);
    if !w.first().is_some_and(|k| k.eq_ignore_ascii_case("SEQ")) {
        return None;
    }
    let id = w.get(1).map(|s| s.to_lowercase())?;
    let restart = w
        .iter()
        .position(|x| x.eq_ignore_ascii_case("\\s"))
        .and_then(|k| w.get(k + 1))
        .and_then(|v| v.parse::<u64>().ok());
    if w.iter().any(|x| x.eq_ignore_ascii_case("\\s"))
        && !restart.is_some_and(|n| (1..=9).contains(&n))
    {
        return None;
    }
    // `\c` repeats the number last shown, not the counter next in line.
    // A hidden repeat stays hidden and advances neither counter.
    if w.iter().any(|x| x.eq_ignore_ascii_case("\\c")) {
        if w.iter().any(|x| x.eq_ignore_ascii_case("\\h")) {
            return None;
        }
        let n = emitted.get(&id).copied().unwrap_or(0);
        return Some(format(n, &w));
    }
    let c = counters.entry((id.clone(), restart)).or_insert(0);
    let reset = w
        .iter()
        .position(|x| x.eq_ignore_ascii_case("\\r"))
        .and_then(|k| w.get(k + 1))
        .and_then(|v| v.parse::<u64>().ok());
    if let Some(r) = reset {
        *c = r;
    } else {
        *c = c.saturating_add(1);
    }
    if w.iter().any(|x| x.eq_ignore_ascii_case("\\h")) {
        return None;
    }
    let out = format(*c, &w);
    emitted.insert(id, *c);
    Some(out)
}

/// Collects fields and label texts in one pass. `markers` holds the nodes
/// past deletions in the body stand after: an empty replacement deletes,
/// and what follows it renumbers. What stands before keeps its bytes.
/// True if the node itself sits in a subtree the main walk skips:
/// deleted or moved-away runs, text boxes, or fallback content.
fn under_excluded(t: &Tree, mut n: NodeId, stop: NodeId) -> Result<bool, Error> {
    loop {
        if n == stop {
            return Ok(false);
        }
        if let Some(name) = t.name(n)? {
            if name.namespace == Some(W)
                && matches!(
                    name.local,
                    "txbxContent" | "del" | "moveFrom" | "delInstrText"
                )
            {
                return Ok(true);
            }
            if name.namespace == Some(MC) && name.local == "Fallback" {
                return Ok(true);
            }
        }
        let Some(p) = t.parent(n)? else {
            return Ok(false);
        };
        n = p;
    }
}

struct Collected {
    fields: Vec<Field>,
    events: Vec<Event>,
    /// Lowercased bookmark name -> the `w:p` where the bookmark starts.
    bookmark_para: HashMap<String, NodeId>,
}

fn collect(
    t: &Tree,
    root: NodeId,
    inserted: &HashSet<NodeId>,
    labels: &HashSet<String>,
    markers: &HashSet<NodeId>,
    all: bool,
    headings: &HashMap<NodeId, u8>,
) -> Result<Collected, Error> {
    let mut fields: Vec<Field> = vec![];
    let mut events = vec![];
    let mut open: Vec<Open> = vec![];
    let mut bookmark_para: HashMap<String, NodeId> = HashMap::new();
    let mut pending_bm_para: Vec<String> = vec![];
    // Bookmarks enclosing the current node, for the write anchor below.
    // Only followed bookmarks can resolve a REF, so the rest stay out,
    // like in the events.
    let mut bstack: Vec<(String, String)> = vec![];
    // The whole-document pass rewrites every stale result, follows every
    // bookmark, and honors heading restarts; the insertion pass only
    // touches fields at or after the edit.
    let mut after = all;
    // Explicit stack: (node, inside inserted content, enclosing paragraph).
    // Children are pushed in reverse so they pop in order.
    let mut stack: Vec<(NodeId, bool, Option<NodeId>)> = vec![];
    let kids: Vec<NodeId> = t.elements(root)?.collect();
    for k in kids.into_iter().rev() {
        stack.push((k, false, None));
    }
    while let Some((n, inside0, para0)) = stack.pop() {
        // Past a deletion the numbers change: what follows renumbers,
        // while what stands before keeps its bytes.
        if markers.contains(&n) {
            after = true;
        }
        // A body heading restarts the `SEQ` sequences that name its level.
        if let Some(lvl) = headings.get(&n) {
            events.push(Event::Heading(*lvl));
        }
        let inside = inside0 || inserted.contains(&n);
        if inside {
            after = true;
        }
        let Some(name) = t.name(n)? else { continue };
        let local = name.local;
        let para = if name.namespace == Some(W) && local == "p" {
            if !pending_bm_para.is_empty() {
                for bm in pending_bm_para.drain(..) {
                    bookmark_para.entry(bm).or_insert(n);
                }
            }
            Some(n)
        } else {
            para0
        };
        if name.namespace == Some(MC) && local == "Fallback" {
            continue;
        }
        if name.namespace == Some(M) && local == "t" {
            if !open.last().is_some_and(|o| !o.in_result) {
                let field = open.last().map(|o| o.index);
                events.push(Event::Text(t.text_content(n)?, field, false));
            }
            continue;
        }
        if name.namespace == Some(W) {
            match local {
                "txbxContent" | "del" | "moveFrom" | "delInstrText" => continue,
                "instrText" => {
                    if let Some(o) = open.last() {
                        let text = t.text_content(n)?;
                        if !o.in_result {
                            fields[o.index].code.push_str(&text);
                        } else if fields[o.index].in_code {
                            // The result of a field nested in a code is code
                            // text of the field around it.
                            fields[o.index].texts.push(n);
                            fields[o.index].old.push_str(&text);
                        }
                    }
                    continue;
                }
                "fldSimple" => {
                    let code = t
                        .attribute(n, Some(W), "instr")?
                        .map(|v| v.into_owned())
                        .unwrap_or_default();
                    let index = fields.len();
                    let in_code = open.last().is_some_and(|o| !o.in_result);
                    let mut texts = vec![];
                    let mut seps = vec![];
                    let mut old = String::new();
                    // In a code, the result of a field is code text.
                    // Otherwise the collapsed text is split around
                    // bookmarks nested in the cached result, so a REF
                    // elsewhere can resolve them. The anchor records what
                    // encloses the first cached run, mirroring the main
                    // walk below.
                    let mut buf = String::new();
                    let mut anchor = HashSet::new();
                    let mut sub: Vec<(String, String)> = bstack.clone();
                    let mut anchored = false;
                    // True once the first retained `w:t` is scanned: the
                    // next flush starts there and claims the in-place
                    // number projection.
                    let mut first_pending = false;
                    for d in t.descendants(n)? {
                        if under_excluded(t, d, n)? {
                            continue;
                        }
                        if in_code {
                            if t.is(d, Some(W), "instrText")? {
                                old.push_str(&t.text_content(d)?);
                                texts.push(d);
                            }
                            continue;
                        }
                        let Some(dname) = t.name(d)? else {
                            continue;
                        };
                        if dname.namespace != Some(W) {
                            continue;
                        }
                        if dname.local == "bookmarkStart" {
                            let nm = t
                                .attribute(d, Some(W), "name")?
                                .map(|v| v.into_owned())
                                .unwrap_or_default();
                            if nm.to_lowercase().starts_with("_ref")
                                || labels.contains(&nm.to_lowercase())
                                || all
                            {
                                // A pending first `w:t` claims its event
                                // even when it holds no text: flushing an
                                // empty buffer puts the flagged event at
                                // its actual position, before this mark.
                                if !buf.is_empty() || first_pending {
                                    events.push(Event::Text(
                                        std::mem::take(&mut buf),
                                        Some(index),
                                        std::mem::take(&mut first_pending),
                                    ));
                                }
                                let id = t
                                    .attribute(d, Some(W), "id")?
                                    .map(|v| v.into_owned())
                                    .unwrap_or_default();
                                events.push(Event::Open(id.clone(), nm.clone()));
                                sub.push((id, nm));
                            }
                            continue;
                        }
                        if dname.local == "bookmarkEnd" {
                            // See above: an empty first `w:t` still
                            // claims its event at its position.
                            if !buf.is_empty() || first_pending {
                                events.push(Event::Text(
                                    std::mem::take(&mut buf),
                                    Some(index),
                                    std::mem::take(&mut first_pending),
                                ));
                            }
                            let id = t
                                .attribute(d, Some(W), "id")?
                                .map(|v| v.into_owned())
                                .unwrap_or_default();
                            events.push(Event::Close(id.clone()));
                            if let Some(k) = sub.iter().position(|(i, _)| i == &id) {
                                sub.remove(k);
                            }
                            continue;
                        }
                        match dname.local {
                            "t" => {
                                if texts.is_empty() && !anchored {
                                    anchored = true;
                                    anchor =
                                        sub.iter().map(|(_, name)| name.to_lowercase()).collect();
                                }
                                if texts.is_empty() {
                                    // The first retained `w:t` starts
                                    // here: flush any separators before
                                    // it so they cannot claim the
                                    // in-place number projection.
                                    if !buf.is_empty() {
                                        events.push(Event::Text(
                                            std::mem::take(&mut buf),
                                            Some(index),
                                            false,
                                        ));
                                    }
                                    first_pending = true;
                                }
                                old.push_str(&t.text_content(d)?);
                                texts.push(d);
                                buf.push_str(&t.text_content(d)?);
                            }
                            "tab" => {
                                old.push('\t');
                                seps.push(d);
                                buf.push('\t');
                            }
                            "cr" => {
                                old.push('\n');
                                seps.push(d);
                                buf.push('\n');
                            }
                            "noBreakHyphen" => {
                                old.push('\u{2011}');
                                seps.push(d);
                                buf.push('\u{2011}');
                            }
                            "br" => {
                                // A page or column break is no text of a label.
                                if t.attribute(d, Some(W), "type")?
                                    .is_some_and(|v| v != "textWrapping")
                                {
                                    continue;
                                }
                                old.push('\n');
                                seps.push(d);
                                buf.push('\n');
                            }
                            _ => {}
                        }
                    }
                    fields.push(Field {
                        code,
                        texts,
                        seps,
                        end: None,
                        end_mark: None,
                        simple: Some(n),
                        separated: true,
                        anchor,
                        after,
                        inside,
                        in_code,
                        para,
                        old: old.clone(),
                    });
                    if in_code {
                        events.push(Event::Text(old, Some(index), false));
                    } else if !buf.is_empty() || first_pending {
                        // An empty trailing cache still emits its
                        // flagged event rather than falling back to
                        // the end marker.
                        events.push(Event::Text(
                            buf,
                            Some(index),
                            std::mem::take(&mut first_pending),
                        ));
                    }
                    events.push(Event::FieldEnd(index));
                    continue;
                }
                "fldChar" => {
                    match t.attribute(n, Some(W), "fldCharType")?.as_deref() {
                        Some("begin") => {
                            let in_code = open.last().is_some_and(|o| !o.in_result);
                            open.push(Open {
                                index: fields.len(),
                                in_result: false,
                            });
                            fields.push(Field {
                                code: String::new(),
                                texts: vec![],
                                seps: vec![],
                                end: None,
                                end_mark: None,
                                simple: None,
                                separated: false,
                                anchor: HashSet::new(),
                                after,
                                inside,
                                in_code,
                                para,
                                old: String::new(),
                            });
                        }
                        Some("separate") => {
                            if let Some(o) = open.last_mut() {
                                o.in_result = true;
                                fields[o.index].separated = true;
                            }
                        }
                        Some("end") => {
                            if let Some(o) = open.pop() {
                                fields[o.index].end = t.parent(n)?;
                                fields[o.index].end_mark = Some(n);
                                events.push(Event::FieldEnd(o.index));
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
                "bookmarkStart" => {
                    let nm = t
                        .attribute(n, Some(W), "name")?
                        .map(|v| v.into_owned())
                        .unwrap_or_default();
                    let lower = nm.to_lowercase();
                    if all {
                        if let Some(p) = para {
                            bookmark_para.entry(lower.clone()).or_insert(p);
                        } else {
                            pending_bm_para.push(lower.clone());
                        }
                    }
                    if lower.starts_with("_ref") || labels.contains(&lower) || all {
                        let id = t
                            .attribute(n, Some(W), "id")?
                            .map(|v| v.into_owned())
                            .unwrap_or_default();
                        events.push(Event::Open(id.clone(), nm.clone()));
                        bstack.push((id, nm));
                    }
                    continue;
                }
                "bookmarkEnd" => {
                    let id = t
                        .attribute(n, Some(W), "id")?
                        .map(|v| v.into_owned())
                        .unwrap_or_default();
                    events.push(Event::Close(id.clone()));
                    if let Some(k) = bstack.iter().position(|(i, _)| i == &id) {
                        bstack.remove(k);
                    }
                    continue;
                }
                "t" | "tab" | "br" | "cr" | "noBreakHyphen" => {
                    let s = match local {
                        "t" => t.text_content(n)?,
                        "tab" => "\t".to_string(),
                        "noBreakHyphen" => "\u{2011}".to_string(),
                        // A page or column break is no text of a label.
                        "br" if t
                            .attribute(n, Some(W), "type")?
                            .is_some_and(|v| v != "textWrapping") =>
                        {
                            continue;
                        }
                        _ => "\n".to_string(),
                    };
                    let in_code = open.last().is_some_and(|o| !o.in_result);
                    if in_code {
                        continue;
                    }
                    let field = open.last().map(|o| o.index);
                    // Only the first retained `w:t` claims the in-place
                    // number projection: separators share the event
                    // shape, but the writer detaches them.
                    let first_wt =
                        local == "t" && field.is_some_and(|f| fields[f].texts.is_empty());
                    if let Some(f) = field {
                        if local == "t" {
                            // The first cached text is where a rewrite
                            // lands: record what encloses it.
                            if fields[f].texts.is_empty() {
                                fields[f].anchor =
                                    bstack.iter().map(|(_, name)| name.to_lowercase()).collect();
                            }
                            fields[f].texts.push(n);
                        } else {
                            // A tab or line break of the result: detached
                            // with the old text on a rewrite.
                            fields[f].seps.push(n);
                        }
                        fields[f].old.push_str(&s);
                    }
                    events.push(Event::Text(s, field, first_wt));
                    continue;
                }
                _ => {}
            }
        }
        let kids: Vec<NodeId> = t.elements(n)?.collect();
        for k in kids.into_iter().rev() {
            stack.push((k, inside, para));
        }
    }
    Ok(Collected {
        fields,
        events,
        bookmark_para,
    })
}

/// Updates the results after an insertion and returns how many fields
/// outside it changed. `deleted` holds the nodes past empty replacements
/// in the body, so that a replacement by nothing renumbers what stands
/// after it: an insertion of nothing otherwise changes nothing.
pub(crate) fn update(
    doc: &mut Document,
    s: &SessionState,
    nodes: &[Vec<NodeId>],
    deleted: &[NodeId],
) -> Result<usize, Error> {
    let labels: HashSet<String> = s
        .labels
        .values()
        .map(|l| l.bookmark.to_lowercase())
        .collect();
    let main = s.main.clone();
    let empty = HashMap::new();
    update_inner(doc, &main, &labels, nodes, deleted, false, &empty, None)
}

/// Footnote or endnote numbering configuration from `settings.xml` or `sectPr`.
#[derive(Debug, Clone)]
struct NotePr {
    fmt: Option<String>,
    start: Option<i64>,
    restart: Option<String>,
}

fn read_note_pr(t: &Tree, parent: NodeId, local: &str) -> Result<Option<NotePr>, Error> {
    let Some(el) = t.child(parent, Some(W), local)? else {
        return Ok(None);
    };
    let val = |child_name: &str| -> Result<Option<String>, Error> {
        let Some(c) = t.child(el, Some(W), child_name)? else {
            return Ok(None);
        };
        Ok(t.attribute(c, Some(W), "val")?.map(|v| v.into_owned()))
    };
    Ok(Some(NotePr {
        fmt: val("numFmt")?,
        start: val("numStart")?.and_then(|v| v.parse::<i64>().ok()),
        restart: val("numRestart")?,
    }))
}

fn effective_note_pr(
    doc_pr: Option<&NotePr>,
    sec_pr: Option<&NotePr>,
    default_fmt: &str,
) -> (String, i64, String) {
    let fmt = sec_pr
        .and_then(|p| p.fmt.as_deref())
        .or_else(|| doc_pr.and_then(|p| p.fmt.as_deref()))
        .unwrap_or(default_fmt)
        .to_string();
    let start = sec_pr
        .and_then(|p| p.start)
        .or_else(|| doc_pr.and_then(|p| p.start))
        .unwrap_or(1);
    let restart = sec_pr
        .and_then(|p| p.restart.as_deref())
        .or_else(|| doc_pr.and_then(|p| p.restart.as_deref()))
        .unwrap_or("continuous")
        .to_string();
    (fmt, start, restart)
}

/// Computes the formatted note number for every bookmark that encloses a
/// `w:footnoteReference` or `w:endnoteReference` in the body.
fn collect_note_bookmarks(
    doc: &mut Document,
    main: &str,
) -> Result<HashMap<String, String>, Error> {
    // Document-level footnotePr / endnotePr from word/settings.xml if present.
    let settings_part = doc
        .relationships(main)?
        .into_iter()
        .find(|r| r.kind.rsplit('/').next() == Some("settings"))
        .and_then(|r| r.part);
    let (doc_fn, doc_en) = if let Some(sp) = settings_part {
        let st = doc.xml(&sp)?;
        let root = st.root_element();
        (
            read_note_pr(st, root, "footnotePr")?,
            read_note_pr(st, root, "endnotePr")?,
        )
    } else {
        (None, None)
    };

    let t = doc.xml(main)?;
    let Some(body) = t.child(t.root_element(), Some(W), "body")? else {
        return Ok(HashMap::new());
    };

    // First collect section-level footnotePr/endnotePr in order.
    let mut sec_prs: Vec<(Option<NotePr>, Option<NotePr>)> = vec![];
    for child in t.elements(body)? {
        if t.is(child, Some(W), "sectPr")? {
            sec_prs.push((
                read_note_pr(t, child, "footnotePr")?,
                read_note_pr(t, child, "endnotePr")?,
            ));
        } else if t.is(child, Some(W), "p")?
            && let Some(ppr) = t.child(child, Some(W), "pPr")?
            && let Some(spr) = t.child(ppr, Some(W), "sectPr")?
        {
            sec_prs.push((
                read_note_pr(t, spr, "footnotePr")?,
                read_note_pr(t, spr, "endnotePr")?,
            ));
        }
    }

    let mut out: HashMap<String, String> = HashMap::new();
    let mut sec_idx: usize = 0;
    let mut fn_count: Option<i64> = None;
    let mut en_count: Option<i64> = None;
    let mut bstack: Vec<(String, String)> = vec![];

    // Walk body in document order, tracking section ends and open bookmarks.
    let mut stack: Vec<(NodeId, bool)> = vec![];
    let kids: Vec<NodeId> = t.elements(body)?.collect();
    for k in kids.into_iter().rev() {
        stack.push((k, false));
    }
    while let Some((n, is_sec_end)) = stack.pop() {
        if is_sec_end {
            sec_idx += 1;
            let (sec_fn, sec_en) = sec_prs
                .get(sec_idx)
                .map(|(a, b)| (a.as_ref(), b.as_ref()))
                .unwrap_or((None, None));
            let (_, _, fn_restart) = effective_note_pr(doc_fn.as_ref(), sec_fn, "decimal");
            if fn_restart == "eachSect" {
                fn_count = None;
            }
            let (_, _, en_restart) = effective_note_pr(doc_en.as_ref(), sec_en, "lowerRoman");
            if en_restart == "eachSect" {
                en_count = None;
            }
            continue;
        }
        let Some(name) = t.name(n)? else { continue };
        if name.namespace == Some(MC) && name.local == "Fallback" {
            continue;
        }
        if name.namespace == Some(W) {
            match name.local {
                "txbxContent" | "del" | "moveFrom" | "delInstrText" => continue,
                "bookmarkStart" => {
                    let id = t
                        .attribute(n, Some(W), "id")?
                        .map(|v| v.into_owned())
                        .unwrap_or_default();
                    let nm = t
                        .attribute(n, Some(W), "name")?
                        .map(|v| v.into_owned())
                        .unwrap_or_default();
                    if !nm.is_empty() {
                        bstack.push((id, nm));
                    }
                    continue;
                }
                "bookmarkEnd" => {
                    let id = t
                        .attribute(n, Some(W), "id")?
                        .map(|v| v.into_owned())
                        .unwrap_or_default();
                    if let Some(k) = bstack.iter().position(|(i, _)| i == &id) {
                        bstack.remove(k);
                    }
                    continue;
                }
                "footnoteReference" | "endnoteReference" => {
                    let custom = t
                        .attribute(n, Some(W), "customMarkFollows")?
                        .is_some_and(|v| matches!(&*v, "1" | "true" | "on"));
                    if custom {
                        continue;
                    }
                    let is_fn = name.local == "footnoteReference";
                    let (sec_fn, sec_en) = sec_prs
                        .get(sec_idx)
                        .map(|(a, b)| (a.as_ref(), b.as_ref()))
                        .unwrap_or((None, None));
                    let (fmt, start, restart) = if is_fn {
                        effective_note_pr(doc_fn.as_ref(), sec_fn, "decimal")
                    } else {
                        effective_note_pr(doc_en.as_ref(), sec_en, "lowerRoman")
                    };
                    if restart == "eachPage" {
                        continue;
                    }
                    let counter = if is_fn { &mut fn_count } else { &mut en_count };
                    let val = match *counter {
                        Some(v) => v.saturating_add(1),
                        None => start,
                    };
                    *counter = Some(val);
                    let formatted = format_number(val, &fmt);
                    for (_, bm) in &bstack {
                        out.entry(bm.to_lowercase())
                            .or_insert_with(|| formatted.clone());
                    }
                    continue;
                }
                "p" => {
                    // If this paragraph ends a section, push a sentinel after its children.
                    let ends_sec = t
                        .child(n, Some(W), "pPr")?
                        .and_then(|ppr| t.child(ppr, Some(W), "sectPr").ok().flatten())
                        .is_some();
                    if ends_sec {
                        stack.push((n, true));
                    }
                }
                _ => {}
            }
        }
        let kids: Vec<NodeId> = t.elements(n)?.collect();
        for k in kids.into_iter().rev() {
            stack.push((k, false));
        }
    }
    Ok(out)
}

/// Visible text and style info for one accepted body paragraph, used by `STYLEREF`.
#[derive(Debug, Clone)]
struct BodyParaInfo {
    node: NodeId,
    block_idx: usize,
    style_id: Option<String>,
    text: String,
    char_runs: HashMap<String, String>,
}

/// Scans body paragraphs for `STYLEREF` resolution, reflecting the current
/// tree state (including updated `SEQ`/`REF` results).
fn scan_body_paragraphs(
    t: &Tree,
    body: NodeId,
    styles: &Styles,
) -> Result<Vec<BodyParaInfo>, Error> {
    let mut out = vec![];
    let mut top_blocks: Vec<NodeId> = vec![];
    for child in t.children(body)? {
        if crate::view::walk::listed(t, child)? {
            top_blocks.push(child);
        }
    }
    for (block_idx, blk) in top_blocks.into_iter().enumerate() {
        let mut stack = vec![blk];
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
                    // Skip paragraphs whose paragraph mark is deleted.
                    if let Some(ppr) = t.child(n, Some(W), "pPr")?
                        && let Some(rpr) = t.child(ppr, Some(W), "rPr")?
                        && (t.child(rpr, Some(W), "del")?.is_some()
                            || t.child(rpr, Some(W), "moveFrom")?.is_some())
                    {
                        continue;
                    }
                    let direct_style = t
                        .child(n, Some(W), "pPr")?
                        .and_then(|ppr| t.child(ppr, Some(W), "pStyle").ok().flatten())
                        .and_then(|ps| {
                            t.attribute(ps, Some(W), "val")
                                .ok()
                                .flatten()
                                .map(|v| v.into_owned())
                        });
                    let resolved_style = styles.paragraph_style(direct_style.as_deref());
                    let style_id = direct_style.or_else(|| resolved_style.map(|s| s.id.clone()));
                    let (text, char_runs) = read_para_visible_text(t, n)?;
                    out.push(BodyParaInfo {
                        node: n,
                        block_idx,
                        style_id,
                        text,
                        char_runs,
                    });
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
    Ok(out)
}

fn read_para_visible_text(t: &Tree, p: NodeId) -> Result<(String, HashMap<String, String>), Error> {
    let mut text = String::new();
    let mut char_runs: HashMap<String, String> = HashMap::new();
    let mut in_code: Vec<bool> = vec![];
    // Explicit stack: (node, active character style id).
    let mut stack: Vec<(NodeId, Option<String>)> = vec![];
    let kids: Vec<NodeId> = t.elements(p)?.collect();
    for k in kids.into_iter().rev() {
        stack.push((k, None));
    }
    while let Some((n, rstyle)) = stack.pop() {
        let Some(name) = t.name(n)? else { continue };
        if name.namespace == Some(MC) && name.local == "Fallback" {
            continue;
        }
        if name.namespace == Some(M) && name.local == "t" {
            if !in_code.contains(&true) {
                text.push_str(&t.text_content(n)?);
            }
            continue;
        }
        if name.namespace != Some(W) {
            continue;
        }
        match name.local {
            "pPr" | "rPr" | "txbxContent" | "del" | "moveFrom" | "delInstrText" => continue,
            "r" => {
                let rs = t
                    .child(n, Some(W), "rPr")?
                    .and_then(|rpr| t.child(rpr, Some(W), "rStyle").ok().flatten())
                    .and_then(|el| {
                        t.attribute(el, Some(W), "val")
                            .ok()
                            .flatten()
                            .map(|v| v.into_owned())
                    })
                    .or(rstyle);
                let kids: Vec<NodeId> = t.elements(n)?.collect();
                for k in kids.into_iter().rev() {
                    stack.push((k, rs.clone()));
                }
                continue;
            }
            "fldChar" => {
                match t.attribute(n, Some(W), "fldCharType")?.as_deref() {
                    Some("begin") => in_code.push(true),
                    Some("separate") => {
                        if let Some(last) = in_code.last_mut() {
                            *last = false;
                        }
                    }
                    Some("end") => {
                        in_code.pop();
                    }
                    _ => {}
                }
                continue;
            }
            "t" | "tab" | "noBreakHyphen" => {
                if !in_code.contains(&true) {
                    let s = match name.local {
                        "t" => t.text_content(n)?,
                        "tab" => "\t".into(),
                        _ => "\u{2011}".into(),
                    };
                    text.push_str(&s);
                    if let Some(rs) = &rstyle {
                        char_runs.entry(rs.clone()).or_default().push_str(&s);
                    }
                }
                continue;
            }
            _ => {
                let kids: Vec<NodeId> = t.elements(n)?.collect();
                for k in kids.into_iter().rev() {
                    stack.push((k, rstyle.clone()));
                }
            }
        }
    }
    Ok((text, char_runs))
}

/// Extra document context used by whole-document `update_all`.
struct ExtraContext {
    styles: Styles,
    list_contexts: HashMap<NodeId, ComputedList>,
    note_bookmarks: HashMap<String, String>,
    body_paras: Vec<BodyParaInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NumRefMode {
    Plain,
    Relative,
    Full,
}

struct ParsedRef {
    target: String,
    num_mode: Option<NumRefMode>,
    suppress_non_delim: bool,
}

fn parse_ref(w: &[String]) -> Option<ParsedRef> {
    if !w.first().is_some_and(|k| k.eq_ignore_ascii_case("REF")) {
        return None;
    }
    let target = w.get(1)?.to_lowercase();
    let mut num_mode: Option<NumRefMode> = None;
    let mut suppress_non_delim = false;
    let mut i = 2;
    while i < w.len() {
        let sw = w[i].to_ascii_lowercase();
        match sw.as_str() {
            "\\h" => i += 1,
            "\\n" => {
                if num_mode.is_none() {
                    num_mode = Some(NumRefMode::Plain);
                }
                i += 1;
            }
            "\\r" => {
                if num_mode != Some(NumRefMode::Full) {
                    num_mode = Some(NumRefMode::Relative);
                }
                i += 1;
            }
            "\\w" => {
                num_mode = Some(NumRefMode::Full);
                i += 1;
            }
            "\\t" => {
                suppress_non_delim = true;
                i += 1;
            }
            "\\*" => {
                i += 2;
            }
            // Position-dependent (`\p`) or unsupported switches: leave untouched.
            _ => return None,
        }
    }
    Some(ParsedRef {
        target,
        num_mode,
        suppress_non_delim,
    })
}

fn parse_noteref(w: &[String]) -> Option<String> {
    if !w.first().is_some_and(|k| k.eq_ignore_ascii_case("NOTEREF")) {
        return None;
    }
    let target = w.get(1)?.to_lowercase();
    let mut i = 2;
    while i < w.len() {
        let sw = w[i].to_ascii_lowercase();
        match sw.as_str() {
            "\\f" | "\\h" => i += 1,
            "\\*" => i += 2,
            _ => return None,
        }
    }
    Some(target)
}

struct ParsedStyleRef {
    style_arg: String,
    bottom_up: bool,
    num_mode: Option<NumRefMode>,
    suppress_non_delim: bool,
}

fn parse_styleref(w: &[String]) -> Option<ParsedStyleRef> {
    if !w
        .first()
        .is_some_and(|k| k.eq_ignore_ascii_case("STYLEREF"))
    {
        return None;
    }
    let style_arg = w.get(1)?.clone();
    let mut bottom_up = false;
    let mut num_mode: Option<NumRefMode> = None;
    let mut suppress_non_delim = false;
    let mut i = 2;
    while i < w.len() {
        let sw = w[i].to_ascii_lowercase();
        match sw.as_str() {
            "\\l" => {
                bottom_up = true;
                i += 1;
            }
            "\\n" => {
                if num_mode.is_none() {
                    num_mode = Some(NumRefMode::Plain);
                }
                i += 1;
            }
            "\\r" => {
                if num_mode != Some(NumRefMode::Full) {
                    num_mode = Some(NumRefMode::Relative);
                }
                i += 1;
            }
            "\\w" => {
                num_mode = Some(NumRefMode::Full);
                i += 1;
            }
            "\\t" => {
                suppress_non_delim = true;
                i += 1;
            }
            "\\*" => {
                i += 2;
            }
            _ => return None,
        }
    }
    Some(ParsedStyleRef {
        style_arg,
        bottom_up,
        num_mode,
        suppress_non_delim,
    })
}

fn resolve_styleref_style<'a>(styles: &'a Styles, arg: &str) -> Option<&'a Style> {
    if arg.len() == 1
        && let Some(c) = arg.chars().next()
        && ('1'..='9').contains(&c)
    {
        let heading = format!("Heading {c}");
        return styles.find_of(StyleKind::Paragraph, &heading);
    }
    styles.find(arg)
}

fn format_para_num(
    target_para: NodeId,
    from_para: Option<NodeId>,
    mode: NumRefMode,
    suppress_non_delim: bool,
    list_contexts: &HashMap<NodeId, ComputedList>,
) -> String {
    let raw = match list_contexts.get(&target_para) {
        Some(cl) => match mode {
            NumRefMode::Plain => cl.ref_plain(),
            NumRefMode::Full => cl.ref_full(),
            NumRefMode::Relative => {
                let from_cl = from_para.and_then(|p| list_contexts.get(&p));
                cl.ref_relative(from_cl)
            }
        },
        None => "0".to_string(),
    };
    if suppress_non_delim {
        suppress_non_delimiters(&raw)
    } else {
        raw
    }
}

fn match_styleref_para<'a>(
    para: &'a BodyParaInfo,
    style: &Style,
) -> Option<(&'a BodyParaInfo, &'a str)> {
    if style.kind == StyleKind::Character {
        para.char_runs.get(&style.id).map(|t| (para, t.as_str()))
    } else if para.style_id.as_deref() == Some(style.id.as_str()) {
        Some((para, para.text.as_str()))
    } else {
        None
    }
}

fn resolve_styleref_in_body(
    sr: &ParsedStyleRef,
    from_para: Option<NodeId>,
    w: &[String],
    ctx: &ExtraContext,
) -> Option<String> {
    let style = resolve_styleref_style(&ctx.styles, &sr.style_arg)?;
    let matched = if sr.bottom_up {
        ctx.body_paras
            .iter()
            .rev()
            .find_map(|p| match_styleref_para(p, style))
    } else {
        let from_idx = from_para
            .and_then(|fp| ctx.body_paras.iter().position(|p| p.node == fp))
            .unwrap_or(ctx.body_paras.len().saturating_sub(1));
        ctx.body_paras[..=from_idx.min(ctx.body_paras.len().saturating_sub(1))]
            .iter()
            .rev()
            .find_map(|p| match_styleref_para(p, style))
            .or_else(|| {
                ctx.body_paras
                    .get(from_idx + 1..)
                    .and_then(|tail| tail.iter().find_map(|p| match_styleref_para(p, style)))
            })
    }?;
    let val = if let Some(mode) = sr.num_mode {
        format_para_num(
            matched.0.node,
            from_para,
            mode,
            sr.suppress_non_delim,
            &ctx.list_contexts,
        )
    } else {
        matched.1.to_string()
    };
    Some(apply_text_format(val, w))
}

fn resolve_styleref_in_section(
    sr: &ParsedStyleRef,
    sec_range: (usize, usize),
    w: &[String],
    ctx: &ExtraContext,
) -> Option<String> {
    let style = resolve_styleref_style(&ctx.styles, &sr.style_arg)?;
    let (first_blk, last_blk) = sec_range;
    let in_sec = |p: &&BodyParaInfo| p.block_idx >= first_blk && p.block_idx <= last_blk;
    let before_sec = |p: &&BodyParaInfo| p.block_idx < first_blk;
    let after_sec = |p: &&BodyParaInfo| p.block_idx > last_blk;

    let matched = if sr.bottom_up {
        ctx.body_paras
            .iter()
            .rev()
            .filter(in_sec)
            .find_map(|p| match_styleref_para(p, style))
            .or_else(|| {
                ctx.body_paras
                    .iter()
                    .rev()
                    .filter(before_sec)
                    .find_map(|p| match_styleref_para(p, style))
            })
            .or_else(|| {
                ctx.body_paras
                    .iter()
                    .rev()
                    .filter(after_sec)
                    .find_map(|p| match_styleref_para(p, style))
            })
    } else {
        ctx.body_paras
            .iter()
            .filter(in_sec)
            .find_map(|p| match_styleref_para(p, style))
            .or_else(|| {
                ctx.body_paras
                    .iter()
                    .rev()
                    .filter(before_sec)
                    .find_map(|p| match_styleref_para(p, style))
            })
            .or_else(|| {
                ctx.body_paras
                    .iter()
                    .filter(after_sec)
                    .find_map(|p| match_styleref_para(p, style))
            })
    }?;
    let val = if let Some(mode) = sr.num_mode {
        format_para_num(
            matched.0.node,
            None,
            mode,
            sr.suppress_non_delim,
            &ctx.list_contexts,
        )
    } else {
        matched.1.to_string()
    };
    Some(apply_text_format(val, w))
}

/// Recomputes every non-layout field result across the document: `SEQ`,
/// `REF` (plain, `\h`, `\n`, `\r`, `\w`, `\t`, `\*`), `NOTEREF`, `STYLEREF`
/// (in body, headers and footers), and `TOC` / Table of Figures entries.
/// Returns how many distinct fields changed.
pub(crate) fn update_all(doc: &mut Document) -> Result<usize, Error> {
    let main = doc.main_part().to_string();
    let (levels, styles, list_contexts, header_footer_ranges, extra_note_parts, default_tab_twips) = {
        let v = doc.views()?;
        let levels: Vec<(NodeId, u8)> = v
            .blocks()
            .iter()
            .filter_map(|b| match (b.kind, b.level) {
                (BlockKind::Paragraph, Some(l)) => Some((b.node, l)),
                _ => None,
            })
            .collect();
        let styles = v.styles().clone();
        let list_contexts = v.list_contexts().clone();
        let block_index: HashMap<_, usize> = v.blocks().iter().map(|b| (b.id, b.index)).collect();
        let last_block_idx = v.blocks().len().saturating_sub(1);
        let mut hf_ranges: Vec<(String, (usize, usize))> = vec![];
        let mut seen_hf: HashSet<String> = HashSet::new();
        for sec in v.sections() {
            let first = sec
                .first_block
                .and_then(|id| block_index.get(&id).copied())
                .unwrap_or(0);
            let last = sec
                .last_block
                .and_then(|id| block_index.get(&id).copied())
                .unwrap_or(last_block_idx);
            for hf in sec.headers.iter().chain(sec.footers.iter()) {
                if seen_hf.insert(hf.part.to_ascii_lowercase()) {
                    hf_ranges.push((hf.part.clone(), (first, last)));
                }
            }
        }
        let default_tab_twips = v
            .sections()
            .first()
            .and_then(|s| s.text_width)
            .map(super::xml::twips)
            .unwrap_or(9026);
        (
            levels,
            styles,
            list_contexts,
            hf_ranges,
            vec!["footnotes", "endnotes"],
            default_tab_twips,
        )
    };
    let mut headings = HashMap::new();
    {
        let t = doc.xml(&main)?;
        let Some(body) = t.child(t.root_element(), Some(W), "body")? else {
            return Ok(0);
        };
        for (node, l) in levels {
            if t.parent(node)? == Some(body) {
                headings.insert(node, l);
            }
        }
    }
    let note_bookmarks = collect_note_bookmarks(doc, &main)?;
    let mut extra = ExtraContext {
        styles,
        list_contexts,
        note_bookmarks,
        body_paras: vec![],
    };

    // Phase A: body fixpoint (SEQ, REF, NOTEREF, STYLEREF in body).
    let empty = HashSet::new();
    let mut total_changed = update_inner(
        doc,
        &main,
        &empty,
        &[],
        &[],
        true,
        &headings,
        Some(&mut extra),
    )?;

    // Collect final bookmark texts, bookmark paragraphs, and body paragraphs
    // for Phase B (headers/footers/notes).
    if !header_footer_ranges.is_empty() || !extra_note_parts.is_empty() {
        let (final_texts, final_bm_para) = {
            let t = doc.xml(&main)?;
            let Some(body) = t.child(t.root_element(), Some(W), "body")? else {
                return Ok(total_changed);
            };
            extra.body_paras = scan_body_paragraphs(t, body, &extra.styles)?;
            let collected = collect(
                t,
                body,
                &HashSet::new(),
                &empty,
                &HashSet::new(),
                true,
                &headings,
            )?;
            let mut bm_texts: HashMap<String, String> = HashMap::new();
            let mut open_marks: Vec<(String, String)> = vec![];
            for e in &collected.events {
                match e {
                    Event::Open(id, name) => open_marks.push((id.clone(), name.clone())),
                    Event::Close(id) => {
                        if let Some(k) = open_marks.iter().position(|(i, _)| i == id) {
                            let (_, name) = open_marks.remove(k);
                            bm_texts.entry(name.to_lowercase()).or_default();
                        }
                    }
                    Event::Text(s, _, _) => {
                        for (_, name) in &open_marks {
                            bm_texts.entry(name.to_lowercase()).or_default().push_str(s);
                        }
                    }
                    _ => {}
                }
            }
            (bm_texts, collected.bookmark_para)
        };

        // Headers and footers: STYLEREF (section-scoped), REF, NOTEREF.
        for (part, sec_range) in &header_footer_ranges {
            total_changed += update_story_part(
                doc,
                part,
                Some(*sec_range),
                &final_texts,
                &final_bm_para,
                &extra,
            )?;
        }

        // Footnotes and endnotes parts: REF, NOTEREF, STYLEREF.
        let note_parts: Vec<String> = doc
            .relationships(&main)?
            .into_iter()
            .filter(|r| {
                r.kind
                    .rsplit('/')
                    .next()
                    .is_some_and(|k| extra_note_parts.contains(&k))
            })
            .filter_map(|r| r.part)
            .collect();
        for part in note_parts {
            total_changed +=
                update_story_part(doc, &part, None, &final_texts, &final_bm_para, &extra)?;
        }
    }

    // Phase C: TOC and Table of Figures/Tables.
    total_changed += super::toc::update_tocs(
        doc,
        &main,
        &extra.styles,
        &extra.list_contexts,
        default_tab_twips,
    )?;

    Ok(total_changed)
}

/// Updates `STYLEREF`, `REF`, and `NOTEREF` fields inside a non-body story
/// part (header, footer, footnotes, endnotes). Touches nothing when no field
/// changes so untouched parts stay byte-identical.
fn update_story_part(
    doc: &mut Document,
    part: &str,
    sec_range: Option<(usize, usize)>,
    body_texts: &HashMap<String, String>,
    body_bm_para: &HashMap<String, NodeId>,
    extra: &ExtraContext,
) -> Result<usize, Error> {
    let t = doc.xml(part)?;
    let root = t.root_element();
    let empty_nodes = HashSet::new();
    let empty_labels = HashSet::new();
    let empty_headings = HashMap::new();
    let collected = collect(
        t,
        root,
        &empty_nodes,
        &empty_labels,
        &empty_nodes,
        true,
        &empty_headings,
    )?;
    if collected.fields.is_empty() {
        return Ok(0);
    }
    let mut writes: Vec<(usize, String)> = vec![];
    for (i, f) in collected.fields.iter().enumerate() {
        if f.in_code {
            continue;
        }
        let w = words(&f.code);
        let new_val = if let Some(sr) = parse_styleref(&w) {
            if let Some(range) = sec_range {
                resolve_styleref_in_section(&sr, range, &w, extra)
            } else {
                resolve_styleref_in_body(&sr, None, &w, extra)
            }
        } else if let Some(nr_target) = parse_noteref(&w) {
            extra
                .note_bookmarks
                .get(&nr_target)
                .map(|v| apply_text_format(v.clone(), &w))
        } else if let Some(pr) = parse_ref(&w) {
            if let Some(mode) = pr.num_mode {
                body_bm_para.get(&pr.target).map(|&target_p| {
                    let s = format_para_num(
                        target_p,
                        None,
                        mode,
                        pr.suppress_non_delim,
                        &extra.list_contexts,
                    );
                    apply_text_format(s, &w)
                })
            } else {
                body_texts
                    .get(&pr.target)
                    .map(|v| apply_text_format(v.clone(), &w))
            }
        } else {
            None
        };
        if let Some(v) = new_val
            && v != f.old
        {
            writes.push((i, v));
        }
    }
    if writes.is_empty() {
        return Ok(0);
    }
    let (changed, _) = apply_field_writes(t, &collected.fields, writes)?;
    Ok(changed)
}

#[allow(clippy::too_many_arguments)]
fn update_inner(
    doc: &mut Document,
    main: &str,
    labels: &HashSet<String>,
    nodes: &[Vec<NodeId>],
    deleted: &[NodeId],
    all: bool,
    headings: &HashMap<NodeId, u8>,
    mut extra: Option<&mut ExtraContext>,
) -> Result<usize, Error> {
    let inserted: HashSet<NodeId> = nodes.iter().flatten().copied().collect();
    // Label bookmarks always start with `_ref` (matched by prefix in
    // `collect`); the insertion pass additionally names its content labels,
    // the whole-document pass needs nothing more.
    if !all {
        let t = doc.xml(main)?;
        let any = nodes.iter().flatten().any(|n| t.kind(*n).is_ok());
        if !any && deleted.is_empty() {
            return Ok(0);
        }
        let markers: HashSet<NodeId> = deleted.iter().copied().collect();
        let ((changed, _), _) = update_once(
            doc,
            main,
            labels,
            &inserted,
            &markers,
            all,
            headings,
            extra.as_deref_mut(),
        )?;
        return Ok(changed);
    }
    // Whole-document fixpoint: repeat until a pass writes nothing, so
    // forward references resolve through any length of chain. Distinct
    // fields are counted, not rewrites. A dependency cycle stops at the
    // cap with the remaining caches left as they are.
    let markers: HashSet<NodeId> = deleted.iter().copied().collect();
    let mut total: HashSet<usize> = HashSet::new();
    let mut pass = 0u64;
    loop {
        let ((_, written), nfields) = update_once(
            doc,
            main,
            labels,
            &inserted,
            &markers,
            all,
            headings,
            extra.as_deref_mut(),
        )?;
        if written.is_empty() {
            break;
        }
        total.extend(written);
        pass += 1;
        if pass > nfields as u64 {
            break;
        }
    }
    Ok(total.len())
}

/// Copies an element and everything it holds into a detached twin, so
/// run properties travel with a run split in two. Comments and
/// processing instructions do not travel; runs do not hold any.
pub(crate) fn copy_element(t: &mut Tree, src: NodeId) -> Result<NodeId, Error> {
    fn qualified(namespace: Option<&str>, prefix: &str, local: &str) -> String {
        let _ = namespace;
        if prefix.is_empty() {
            local.to_string()
        } else {
            format!("{prefix}:{local}")
        }
    }
    let (ns, qn): (Option<String>, String) = match t.name(src)? {
        Some(name) => (
            name.namespace.map(str::to_owned),
            qualified(name.namespace, name.prefix, name.local),
        ),
        None => return Err(Error::Edit("can only copy an element".into())),
    };
    let out = t.create_element(ns.as_deref(), &qn)?;
    let attrs: Vec<(Option<String>, String, String)> = t
        .attributes(src)?
        .into_iter()
        .map(|a| {
            (
                a.name.namespace.map(str::to_owned),
                qualified(a.name.namespace, a.name.prefix, a.name.local),
                a.value.into_owned(),
            )
        })
        .collect();
    for (ns, qn, v) in &attrs {
        t.set_attribute(out, ns.as_deref(), qn, v)?;
    }
    let kids: Vec<NodeId> = t.elements(src)?.collect();
    for k in kids {
        let kind = t.kind(k)?;
        if kind == crate::xml::NodeKind::Element {
            let n = copy_element(t, k)?;
            t.append(out, n)?;
            continue;
        }
        if matches!(
            kind,
            crate::xml::NodeKind::Text | crate::xml::NodeKind::CData
        ) && let Some(text) = t.text(k)?.as_deref().map(str::to_owned)
        {
            let n = t.create_text(&text)?;
            t.append(out, n)?;
        }
    }
    Ok(out)
}

/// Splits the run holding a complex field's end marker so the marker
/// starts its own run, and returns that run. The marker is looked up
/// where it is now: an earlier split in the same run may already have
/// moved it, and a stored run would point at the wrong field. A begin,
/// instruction and end sharing one run would otherwise receive the new
/// result outside the field, where the next pass cannot read it back.
/// Run properties travel with the split, so formatted text after the
/// marker keeps its look. Returns `None` when the marker left the tree,
/// in which case the caller leaves a missing result unwritten rather
/// than guessing a run.
fn split_at_end(t: &mut Tree, mark: NodeId) -> Result<Option<NodeId>, Error> {
    let Some(run) = t.parent(mark)? else {
        return Ok(None);
    };
    let kids: Vec<NodeId> = t.elements(run)?.collect();
    let Some(at) = kids.iter().position(|&k| k == mark) else {
        return Ok(Some(run));
    };
    if at == 0 {
        return Ok(Some(run));
    }
    let tail = t.parse_fragment("<w:r/>", &[("w", W)])?[0];
    if let Some(rpr) = t.child(run, Some(W), "rPr")? {
        let copy = copy_element(t, rpr)?;
        t.append(tail, copy)?;
    }
    for k in &kids[at..] {
        t.detach(*k)?;
    }
    for k in &kids[at..] {
        t.append(tail, *k)?;
    }
    t.insert_after(run, tail)?;
    Ok(Some(tail))
}

/// One pass over the body: number `SEQ` fields, resolve label texts, and
/// rewrite stale results. Returns the fields written outside the
/// insertion, if any, every field written, and fields seen.
#[allow(clippy::too_many_arguments)]
fn update_once(
    doc: &mut Document,
    main: &str,
    labels: &HashSet<String>,
    inserted: &HashSet<NodeId>,
    markers: &HashSet<NodeId>,
    all: bool,
    headings: &HashMap<NodeId, u8>,
    mut extra: Option<&mut ExtraContext>,
) -> Result<((usize, Vec<usize>), usize), Error> {
    let budget = doc.limits().max_total_size;
    let t = doc.xml(main)?;
    let Some(body) = t.child(t.root_element(), Some(W), "body")? else {
        return Ok(((0, vec![]), 0));
    };
    let Collected {
        fields,
        events,
        bookmark_para,
    } = collect(t, body, inserted, labels, markers, all, headings)?;
    // Numbers of SEQ fields, tracked per sequence and restart level: each
    // field's own `\s` level governs it, so mixed levels under one name
    // count independently.
    let mut counters: HashMap<(String, Option<u64>), u64> = HashMap::new();
    let mut emitted: HashMap<String, u64> = HashMap::new();
    let mut new: Vec<Option<String>> = vec![None; fields.len()];
    if all {
        // Whole-document numbering honors `\s` restarts: after each
        // heading of a named level the sequences naming it start again.
        // Only levels 1 to 9 restart, as heading levels do.
        let mut restarts: HashMap<String, HashSet<u64>> = HashMap::new();
        for f in &fields {
            let w = words(&f.code);
            if w.first().is_some_and(|k| k.eq_ignore_ascii_case("SEQ"))
                && let Some(id) = w.get(1).map(|s| s.to_lowercase())
                && let Some(n) = w
                    .iter()
                    .position(|x| x.eq_ignore_ascii_case("\\s"))
                    .and_then(|k| w.get(k + 1))
                    .and_then(|v| v.parse::<u64>().ok())
                && (1..=9).contains(&n)
            {
                restarts.entry(id).or_default().insert(n);
            }
        }
        for e in &events {
            crate::cost::tick(1);
            match e {
                Event::Heading(lvl) => {
                    let lvl = u64::from(*lvl);
                    for (id, lvls) in &restarts {
                        if lvls.contains(&lvl) {
                            counters.insert((id.clone(), Some(lvl)), 0);
                        }
                    }
                }
                Event::FieldEnd(i) => {
                    new[*i] = seq_number(&fields[*i], &mut counters, &mut emitted);
                }
                _ => {}
            }
        }
    } else {
        let mut restart: HashSet<String> = HashSet::new();
        for f in &fields {
            let w = words(&f.code);
            if w.first().is_some_and(|k| k.eq_ignore_ascii_case("SEQ"))
                && w.iter().any(|x| x.eq_ignore_ascii_case("\\s"))
                && let Some(id) = w.get(1)
            {
                restart.insert(id.to_lowercase());
            }
        }
        for (i, f) in fields.iter().enumerate() {
            crate::cost::tick(1);
            let w = words(&f.code);
            let id = w
                .first()
                .is_some_and(|k| k.eq_ignore_ascii_case("SEQ"))
                .then(|| w.get(1).map(|s| s.to_lowercase()))
                .flatten();
            if id.is_some_and(|id| restart.contains(&id)) {
                continue;
            }
            new[i] = seq_number(f, &mut counters, &mut emitted);
        }
    }
    // Label texts, before and after.
    let mut texts: HashMap<String, (String, String)> = HashMap::new();
    let mut open_marks: Vec<(String, String)> = vec![];
    let mut used = 0u64;
    // SEQ fields whose new number is already projected in place at
    // their first retained text (see below).
    let mut seq_emitted: HashSet<usize> = HashSet::new();
    let seq_value = |i: usize| new[i].clone();
    for e in &events {
        crate::cost::tick(1);
        match e {
            Event::Open(id, name) => open_marks.push((id.clone(), name.clone())),
            Event::Close(id) => {
                if let Some(k) = open_marks.iter().position(|(i, _)| i == id) {
                    let (_, name) = open_marks.remove(k);
                    if all {
                        // Even an empty bookmark resolves, so a REF to
                        // it can have a stale result cleared. The entry
                        // is made at the close so a forward reference
                        // does not copy an empty cache first.
                        texts.entry(name.to_lowercase()).or_default();
                    }
                }
            }
            Event::Text(s, field, first) => {
                // A rewritten SEQ lends its new number in place of its
                // first retained `w:t`, so a bookmark reads the number
                // where the cache shows it even beside nested fields:
                // appending at the field's end would put it after them.
                // Separators never claim the emission (the writer
                // detaches them), nor does code text (it falls back to
                // the end marker below). Later texts of the same result
                // stay suppressed.
                let mut emit: Option<String> = None;
                if *first
                    && let Some(f) = field
                    && !fields[*f].in_code
                    && fields[*f].after
                    && new[*f].is_some()
                    && seq_emitted.insert(*f)
                {
                    emit = new[*f].clone();
                }
                for (_, name) in &open_marks {
                    let e = texts.entry(name.to_lowercase()).or_default();
                    e.0.push_str(s);
                    let mut added = s.len();
                    if let Some(v) = &emit {
                        e.1.push_str(v);
                        added = v.len();
                    } else if !field.is_some_and(|f| fields[f].after && new[f].is_some()) {
                        // The text after the insertion keeps the kept bytes of
                        // the fields before it: only a field whose result is
                        // rewritten lends its new number.
                        e.1.push_str(s);
                    }
                    used += (s.len() + added) as u64;
                }
            }
            Event::FieldEnd(f) => {
                if fields[*f].after
                    && let Some(v) = seq_value(*f)
                    && !seq_emitted.contains(f)
                {
                    if fields[*f].in_code || fields[*f].texts.is_empty() {
                        // No retained result text: contribute the number
                        // where the end marker is.
                        for (_, name) in &open_marks {
                            texts.entry(name.to_lowercase()).or_default().1.push_str(&v);
                            used += v.len() as u64;
                        }
                    } else {
                        // No Text event carried the result (e.g. an empty
                        // cache): project the number where its cached
                        // text lives, as before.
                        for name in fields[*f].anchor.clone() {
                            texts.entry(name.to_lowercase()).or_default().1.push_str(&v);
                            used += v.len() as u64;
                        }
                    }
                }
            }
            // Heading marks only steer numbering, above.
            Event::Heading(_) => {}
        }
        if used > budget {
            return Err(Error::Limit {
                what: format!("label bookmarks that hold more than {budget} bytes of text"),
                field: "max_total_size",
                limit: budget,
            });
        }
    }
    // Resolvable cross-references (plain text `REF`, with optional `\h` and
    // `\*` switches) and their targets. Paragraph-number `REF`s (`\n`, `\r`,
    // `\w`), `NOTEREF`s, and `STYLEREF`s are collected alongside for `all`.
    let mut refs: Vec<(usize, String, Vec<String>)> = vec![];
    let mut extra_writes: Vec<(usize, String)> = vec![];
    let has_styleref = all
        && extra.is_some()
        && fields.iter().any(|f| {
            !f.in_code
                && words(&f.code)
                    .first()
                    .is_some_and(|k| k.eq_ignore_ascii_case("STYLEREF"))
        });
    if has_styleref && let Some(ex) = extra.as_deref_mut() {
        ex.body_paras = scan_body_paragraphs(t, body, &ex.styles)?;
    }
    for (i, f) in fields.iter().enumerate() {
        crate::cost::tick(1);
        if f.in_code {
            continue;
        }
        let w = words(&f.code);
        if all && let Some(ex) = extra.as_deref() {
            if let Some(nr_target) = parse_noteref(&w) {
                if let Some(val) = ex.note_bookmarks.get(&nr_target) {
                    let formatted = apply_text_format(val.clone(), &w);
                    if formatted != f.old {
                        extra_writes.push((i, formatted));
                    }
                }
                continue;
            }
            if let Some(sr) = parse_styleref(&w) {
                if let Some(val) = resolve_styleref_in_body(&sr, f.para, &w, ex)
                    && val != f.old
                {
                    extra_writes.push((i, val));
                }
                continue;
            }
            if let Some(pr) = parse_ref(&w) {
                if let Some(mode) = pr.num_mode {
                    if let Some(&target_p) = bookmark_para.get(&pr.target) {
                        let s = format_para_num(
                            target_p,
                            f.para,
                            mode,
                            pr.suppress_non_delim,
                            &ex.list_contexts,
                        );
                        let formatted = apply_text_format(s, &w);
                        if formatted != f.old {
                            extra_writes.push((i, formatted));
                        }
                    }
                    continue;
                }
                if texts.contains_key(&pr.target) {
                    refs.push((i, pr.target, w));
                }
                continue;
            }
            continue;
        }
        if !w.first().is_some_and(|k| k.eq_ignore_ascii_case("REF")) {
            continue;
        }
        if w.iter().skip(2).any(|x| {
            matches!(
                x.to_ascii_lowercase().as_str(),
                "\\r" | "\\n" | "\\w" | "\\p" | "\\d" | "\\t"
            )
        }) {
            continue;
        }
        let Some(target) = w.get(1).map(|s| s.to_lowercase()) else {
            continue;
        };
        if !texts.contains_key(&target) {
            continue;
        }
        refs.push((i, target, w));
    }
    // Dependency cycles (a REF whose target holds another REF back to
    // it, directly or through others, including itself) never settle:
    // each rewrite feeds the next. Their caches stay as they are. Only
    // the whole-document pass looks: the insertion pass runs once.
    // Edges use the first retained text node where a field has one:
    // the actual rewrite anchor. Without one, the write location
    // stands in, so a cached result wholly outside its target does not
    // report a self-cycle it cannot feed.
    let frozen: HashSet<usize> = if all && !refs.is_empty() {
        // Which bookmarks enclose each field's end: where an empty result
        // would be written.
        let mut enclosing: Vec<HashSet<String>> = vec![HashSet::new(); fields.len()];
        {
            let mut open: Vec<(String, String)> = vec![];
            for e in &events {
                match e {
                    Event::Open(id, name) => open.push((id.clone(), name.clone())),
                    Event::Close(id) => {
                        if let Some(k) = open.iter().position(|(i, _)| i == id) {
                            open.remove(k);
                        }
                    }
                    Event::FieldEnd(i) => {
                        for (_, name) in &open {
                            enclosing[*i].insert(name.to_lowercase());
                        }
                    }
                    _ => {}
                }
            }
        }
        // Bookmarks are graph vertices of their own: edges run from each
        // REF to its target and from each bookmark to the REFs it
        // encloses, so one bookmark holding N REFs costs N edges, not
        // N squared.
        #[derive(Clone, Copy, PartialEq, Eq, Hash)]
        enum GNode {
            Ref(usize),
            Mark(usize),
        }
        let in_refs: HashSet<usize> = refs.iter().map(|(i, _, _)| *i).collect();
        let mut enclosed: Vec<(usize, &HashSet<String>)> = vec![];
        for (i, _, _) in &refs {
            let f = &fields[*i];
            if f.texts.is_empty() {
                // No retained text: the write goes to the end marker.
                enclosed.push((*i, &enclosing[*i]));
            } else if !f.anchor.is_empty() {
                enclosed.push((*i, &f.anchor));
            }
            // Otherwise the cached text lies wholly outside any bookmark:
            // no edge, as the rewrite touches nothing a REF could name.
        }
        let mut mark_names: Vec<String> = vec![];
        let mut mark_idx: HashMap<String, usize> = HashMap::new();
        let mut adj: HashMap<GNode, Vec<GNode>> = HashMap::new();
        let mut radj: HashMap<GNode, Vec<GNode>> = HashMap::new();
        let intern =
            |name: &str, mark_names: &mut Vec<String>, mark_idx: &mut HashMap<String, usize>| {
                if let Some(&m) = mark_idx.get(name) {
                    return m;
                }
                let m = mark_names.len();
                mark_names.push(name.to_string());
                mark_idx.insert(name.to_string(), m);
                m
            };
        let link = |a: GNode,
                    b: GNode,
                    adj: &mut HashMap<GNode, Vec<GNode>>,
                    radj: &mut HashMap<GNode, Vec<GNode>>| {
            adj.entry(a).or_default().push(b);
            radj.entry(b).or_default().push(a);
        };
        for (j, marks) in enclosed {
            if !in_refs.contains(&j) {
                continue;
            }
            for m in marks {
                let midx = intern(m, &mut mark_names, &mut mark_idx);
                link(GNode::Mark(midx), GNode::Ref(j), &mut adj, &mut radj);
            }
        }
        for (i, t, _) in &refs {
            let midx = intern(t, &mut mark_names, &mut mark_idx);
            link(GNode::Ref(*i), GNode::Mark(midx), &mut adj, &mut radj);
        }
        // Finish order on the graph.
        let mut visited: HashSet<GNode> = HashSet::new();
        let mut order: Vec<GNode> = vec![];
        let mut all_nodes: Vec<GNode> = refs.iter().map(|(i, _, _)| GNode::Ref(*i)).collect();
        for m in 0..mark_names.len() {
            all_nodes.push(GNode::Mark(m));
        }
        for &v in &all_nodes {
            if visited.contains(&v) {
                continue;
            }
            let mut stack = vec![(v, false)];
            while let Some((n, done)) = stack.pop() {
                if done {
                    order.push(n);
                    continue;
                }
                if !visited.insert(n) {
                    continue;
                }
                stack.push((n, true));
                if let Some(ns) = adj.get(&n) {
                    for w in ns {
                        if !visited.contains(w) {
                            stack.push((*w, false));
                        }
                    }
                }
            }
        }
        // Its reverse, in reverse finish order: each tree is a strongly
        // connected component. In this bipartite graph a cycle always
        // has more than one member, so every multi-node component is
        // a dependency cycle.
        let mut comp: HashMap<GNode, usize> = HashMap::new();
        let mut frozen = HashSet::new();
        let mut cid = 0usize;
        for &v in order.iter().rev() {
            if comp.contains_key(&v) {
                continue;
            }
            let mut members = vec![];
            let mut stack = vec![v];
            comp.insert(v, cid);
            while let Some(n) = stack.pop() {
                members.push(n);
                if let Some(ns) = radj.get(&n) {
                    for &w in ns {
                        if let std::collections::hash_map::Entry::Vacant(e) = comp.entry(w) {
                            e.insert(cid);
                            stack.push(w);
                        }
                    }
                }
            }
            if members.len() > 1 {
                for m in members {
                    if let GNode::Ref(i) = m {
                        frozen.insert(i);
                    }
                }
            }
            cid += 1;
        }
        frozen
    } else {
        HashSet::new()
    };
    let mut writes: Vec<(usize, String)> = vec![];
    // SEQ fields number above; their writes come first, as before.
    for (i, f) in fields.iter().enumerate() {
        if let Some(v) = &new[i]
            && f.after
            && *v != f.old
        {
            writes.push((i, v.clone()));
        }
    }
    for (i, target, w) in &refs {
        if frozen.contains(i) {
            continue;
        }
        let f = &fields[*i];
        let Some((old, now)) = texts.get(target) else {
            continue;
        };
        let formatted = if all {
            apply_text_format(now.clone(), w)
        } else {
            now.clone()
        };
        if (f.inside || old != now || all) && formatted != f.old {
            writes.push((*i, formatted));
        }
    }
    writes.extend(extra_writes);
    let (changed, written) = apply_field_writes(t, &fields, writes)?;
    Ok(((changed, written), fields.len()))
}

fn apply_field_writes(
    t: &mut Tree,
    fields: &[Field],
    writes: Vec<(usize, String)>,
) -> Result<(usize, Vec<usize>), Error> {
    let mut changed = 0;
    let mut written: Vec<usize> = vec![];
    for (i, v) in writes {
        let f = &fields[i];
        if f.in_code && f.texts.is_empty() && f.seps.is_empty() {
            continue;
        }
        if !f.inside {
            changed += 1;
        }
        written.push(i);
        match f.texts.split_first() {
            Some((first, rest)) => {
                for r in rest {
                    t.detach(*r)?;
                }
                for s in &f.seps {
                    t.detach(*s)?;
                }
                // Text up to the first tab, line break or non-breaking hyphen
                // goes into the first w:t; the rest follows it in the same
                // run, with tabs, breaks and non-breaking hyphens as Word
                // writes them.
                let cut = v.find(['\t', '\n', '\u{2011}']).unwrap_or(v.len());
                let (head, tail) = v.split_at(cut);
                t.set_text(*first, head)?;
                let mut at = *first;
                for n in t.parse_fragment(&super::xml::run_text(tail), &[("w", W)])? {
                    t.insert_after(at, n)?;
                    at = n;
                }
                let v = head;
                if (v.starts_with(' ') || v.ends_with(' '))
                    && t.attribute(*first, Some(crate::xml::XML_NS), "space")?
                        .is_none()
                {
                    t.set_attribute(*first, Some(crate::xml::XML_NS), "xml:space", "preserve")?;
                }
            }
            None => {
                for s in &f.seps {
                    t.detach(*s)?;
                }
                // A complex field without a readable result gets one where
                // it belongs: split a shared run at the end marker first
                // so the result lands inside the field, then materialize
                // a missing separator as Word does on update. The marker
                // is looked up where it is now, not where collection saw
                // it: an earlier split of a shared run may have moved it.
                let mut anchor = f.end;
                if f.simple.is_none()
                    && let Some(mark) = f.end_mark
                    && let Some(split) = split_at_end(t, mark)?
                {
                    anchor = Some(split);
                    if !f.separated {
                        let sep = t.parse_fragment(
                            "<w:r><w:fldChar w:fldCharType=\"separate\"/></w:r>",
                            &[("w", W)],
                        )?[0];
                        t.insert_before(split, sep)?;
                    }
                }
                let run = t.parse_fragment(
                    &format!("<w:r>{}</w:r>", super::xml::run_text(&v)),
                    &[("w", W)],
                )?[0];
                match (f.simple, anchor) {
                    (Some(sf), _) => t.append(sf, run)?,
                    (None, Some(end)) => t.insert_before(end, run)?,
                    _ => {}
                }
            }
        }
    }
    Ok((changed, written))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_take_the_format_the_code_asks_for() {
        let w = |s: &str| words(s);
        assert_eq!(format(4, &w("SEQ Table \\* ARABIC")), "4");
        assert_eq!(format(4, &w("SEQ Table \\* roman")), "iv");
        assert_eq!(format(28, &w("SEQ Table \\* ALPHABETIC")), "BB");
        assert_eq!(words("REF \"a b\" \\h"), vec!["REF", "a b", "\\h"]);
        // Past every sane count the number stays Arabic rather than
        // filling memory or hanging on a long alphabetic or Roman form.
        assert_eq!(
            format(u64::MAX, &w("SEQ Table \\* ALPHABETIC")),
            u64::MAX.to_string()
        );
        assert_eq!(
            format(u64::MAX, &w("SEQ Table \\* roman")),
            u64::MAX.to_string()
        );
        assert_eq!(
            format(u64::MAX, &w("SEQ Table \\* ROMAN")),
            u64::MAX.to_string()
        );
        assert_eq!(
            format(65 * 26, &w("SEQ Table \\* alphabetic")),
            (65 * 26).to_string()
        );
        assert_eq!(format(100_001, &w("SEQ Table \\* ROMAN")), "100001");
    }
}
