//! Edit sessions: what the writer learns about a document once, the
//! indices it updates incrementally across insertions, and the undo log
//! that rolls back a failed call without snapshotting the document.

use std::collections::{HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::path::Path;

use crate::content::{Block, Content, Inline, check_label};
use crate::view::{BlockKind, StoryKind, Views};
use crate::xml::{NodeId, Tree};
use crate::{Document, Error, Limits, ns};

use super::ids::{Ids, IdsCheckpoint};
use super::media::Media;
use super::numbering::{Lists, ListsCheckpoint};
use super::place::{self, Anchor, Target};
use super::roles::{Role, StyleBook, StyleBookCheckpoint};
use super::{Inserted, Place, TableStyle, WriteOptions};

const W: &str = ns::W;
const W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";

/// What a label names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LabelKind {
    /// A caption with this label word.
    Caption,
    Heading,
    Equation,
    /// A label the document had before: a `_Ref_` bookmark.
    Document,
}

#[derive(Debug, Clone)]
pub(crate) struct Label {
    pub name: String,
    pub bookmark: String,
    pub kind: LabelKind,
}

/// The context a block is written in.
#[derive(Debug, Clone)]
pub(crate) struct Ctx {
    /// The part the block goes into, which relationships start from.
    pub part: String,
    pub story: StoryKind,
    pub in_cell: bool,
    pub in_box: bool,
    /// The width available, in points.
    pub width: f64,
    /// Whether paragraphs get a `w14:paraId`.
    pub para_ids: bool,
    /// The role of plain paragraphs here.
    pub text: Role,
    /// The alignment of the cell the paragraphs are in.
    pub align: Option<crate::content::Align>,
    /// Where a decimal tab stop stands in the cell, in twips, for
    /// paragraphs aligned on the decimal mark.
    pub decimal: Option<i64>,
    /// What the place is called in an error.
    pub place: &'static str,
}

/// Persistent writer indices held across an [`EditSession`].
pub(crate) struct SessionState {
    pub main: String,
    pub stories: Vec<(String, StoryKind)>,
    pub book: StyleBook,
    pub ids: Ids,
    pub labels: HashMap<String, Label>,
    /// Bookmark names of the document, in lower case.
    pub bookmarks: HashSet<String>,
    pub lists: Lists,
    pub media: Media,
    /// The relationships of each source part, read once: the next free
    /// number, and kind and target to id.
    pub rels: HashMap<String, (u64, HashMap<String, String>)>,
    /// Relationships added during the active call, for rollback.
    pub rels_undo: Vec<(String, u64, String)>,
    pub notes_part: Option<String>,
    pub next_note: i64,
    /// Parts whose root declares `w14` as ignorable.
    pub para_parts: HashMap<String, bool>,
    /// Text width of the section of each top-level block in the body.
    width_of: HashMap<NodeId, f64>,
    /// Text width of the next section after a section-ending paragraph.
    next_width: HashMap<NodeId, f64>,
    page_width: f64,
    /// Main-body nodes inserted since the last field update.
    pending_nodes: Vec<NodeId>,
    /// Main-body nodes after empty replacements since the last field update.
    pending_deleted: Vec<NodeId>,
    /// True when any pending edit may affect `SEQ` or `REF` field results.
    fields_dirty: bool,
    /// True when the document already contains fields (from open or earlier
    /// insertions), so any main-body insertion may stand before a field.
    doc_has_fields: bool,
}

/// The state of one insertion call, borrowing the persistent [`SessionState`].
pub(crate) struct Session<'s, 'o> {
    pub state: &'s mut SessionState,
    pub opts: &'o WriteOptions,
    /// Runs the next paragraph begins with: a footnote's mark.
    pub lead: Option<String>,
    /// The table styles tables got in this call, by id.
    pub table_styles: Vec<String>,
}

impl Deref for Session<'_, '_> {
    type Target = SessionState;

    fn deref(&self) -> &SessionState {
        self.state
    }
}

impl DerefMut for Session<'_, '_> {
    fn deref_mut(&mut self) -> &mut SessionState {
        self.state
    }
}

/// Per-call undo record for [`SessionState`], O(edits in this call).
struct StateCheckpoint {
    ids: IdsCheckpoint,
    book: StyleBookCheckpoint,
    lists: ListsCheckpoint,
    notes_part: Option<String>,
    next_note: i64,
    stories_len: usize,
    pending_nodes_len: usize,
    pending_deleted_len: usize,
    fields_dirty: bool,
    doc_has_fields: bool,
    added_labels: Vec<String>,
    removed_labels: Vec<(String, Label)>,
    added_bookmarks: Vec<String>,
    removed_bookmarks: Vec<String>,
    added_widths: Vec<NodeId>,
}

/// The styles part of the document, if it has one.
pub(crate) fn styles_part(doc: &mut Document) -> Result<Option<String>, Error> {
    let main = doc.main_part().to_string();
    Ok(doc
        .relationships(&main)?
        .into_iter()
        .find(|r| r.kind.ends_with("/styles") && r.part.is_some())
        .and_then(|r| r.part))
}

/// True if the tree's root binds a prefix to `w14` and lists it in
/// `mc:Ignorable`, as files that Word saves do. Only then does the writer
/// give new paragraphs a `w14:paraId`, so that it adds no namespace a
/// reader that does not know it must refuse.
pub(crate) fn ignorable_w14(t: &Tree) -> Result<bool, Error> {
    let root = t.root_element();
    let Some(ign) = t.attribute(root, Some(MC), "Ignorable")? else {
        return Ok(false);
    };
    for p in ign.split_whitespace() {
        if t.namespace_of_prefix(root, p)? == Some(W14) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The labels the content defines, with their kinds, in order.
fn content_labels(blocks: &[Block], out: &mut Vec<(String, LabelKind)>) {
    // Explicit stacks: content nests as deep as its limits allow.
    let mut stack: Vec<&Block> = blocks.iter().rev().collect();
    let mut inl: Vec<&Inline> = vec![];
    while let Some(b) = stack.pop() {
        match b {
            Block::Heading { label, content, .. } => {
                if let Some(l) = label {
                    out.push((l.clone(), LabelKind::Heading));
                }
                inl.extend(content.iter());
            }
            Block::Table(t) => {
                if let Some(l) = &t.label {
                    out.push((l.clone(), LabelKind::Caption));
                }
                for r in t.rows.iter().rev() {
                    for c in r.cells.iter().rev() {
                        stack.extend(c.content.iter().rev());
                    }
                }
            }
            Block::Figure { label: Some(l), .. } => out.push((l.clone(), LabelKind::Caption)),
            Block::Equation { label: Some(l), .. } => out.push((l.clone(), LabelKind::Equation)),
            Block::Paragraph { content, .. } => inl.extend(content.iter()),
            _ => {}
        }
        while let Some(i) = inl.pop() {
            match i {
                Inline::Footnote { content } => stack.extend(content.iter().rev()),
                Inline::Link { content, .. } => inl.extend(content.iter()),
                _ => {}
            }
        }
    }
}

/// True if any block introduces a caption, label or cross-reference that
/// requires updating `SEQ` or `REF` field results.
fn has_fields_or_labels(blocks: &[Block]) -> bool {
    let mut stack: Vec<&Block> = blocks.iter().collect();
    let mut inl: Vec<&Inline> = vec![];
    while let Some(b) = stack.pop() {
        match b {
            Block::Heading { label, content, .. } => {
                if label.is_some() {
                    return true;
                }
                inl.extend(content.iter());
            }
            Block::Table(t) => {
                if t.caption.is_some() || t.label.is_some() {
                    return true;
                }
                for r in &t.rows {
                    for c in &r.cells {
                        stack.extend(c.content.iter());
                    }
                }
            }
            Block::Figure { caption, label, .. } => {
                if !caption.is_empty() || label.is_some() {
                    return true;
                }
            }
            Block::Equation { label, .. } => {
                if label.is_some() {
                    return true;
                }
            }
            Block::Paragraph { content, .. } => inl.extend(content.iter()),
            Block::List(l) => {
                let mut lstack = vec![l];
                while let Some(list) = lstack.pop() {
                    for it in &list.items {
                        inl.extend(it.content.iter());
                        if let Some(sub) = &it.list {
                            lstack.push(sub);
                        }
                    }
                }
            }
            Block::Raw { .. } | Block::Keep { .. } => return true,
            Block::PageBreak | Block::Image { .. } => {}
        }
        while let Some(i) = inl.pop() {
            match i {
                Inline::Reference { .. } | Inline::Field { .. } | Inline::Raw { .. } => {
                    return true;
                }
                Inline::Footnote { content } => stack.extend(content.iter()),
                Inline::Link { content, .. } => inl.extend(content.iter()),
                _ => {}
            }
        }
    }
    false
}

impl SessionState {
    /// Reads the document's styles, numbering, bookmarks, section widths
    /// and existing ids once to start an edit session.
    pub(crate) fn new(doc: &mut Document) -> Result<SessionState, Error> {
        let stories = place::stories(doc)?;
        let styles_part = styles_part(doc)?;
        let main = doc.main_part().to_string();
        let v = doc.views()?;
        let styles = v.styles().clone();
        let numbering = v.numbering().clone();
        let mut bookmarks = HashSet::new();
        let mut labels: HashMap<String, Label> = HashMap::new();
        for b in v.bookmarks() {
            bookmarks.insert(b.name.to_lowercase());
            if let Some(l) = b.name.strip_prefix("_Ref_")
                && b.location.story == StoryKind::Main
            {
                labels.insert(
                    l.to_lowercase(),
                    Label {
                        name: l.to_string(),
                        bookmark: b.name.clone(),
                        kind: LabelKind::Document,
                    },
                );
            }
        }
        let doc_has_fields = !v.fields().is_empty();
        let mut width_of: HashMap<NodeId, f64> = HashMap::new();
        let sections = v.sections().to_vec();
        let mut first_width = None;
        {
            let index: HashMap<_, _> = v
                .blocks()
                .iter()
                .enumerate()
                .map(|(i, b)| (b.id, i))
                .collect();
            let blocks = v.blocks();
            for s in &sections {
                let w = s.text_width.filter(|w| *w > 36.0);
                if first_width.is_none() {
                    first_width = w;
                }
                let (Some(a), Some(z)) = (
                    s.first_block.and_then(|b| index.get(&b)),
                    s.last_block.and_then(|b| index.get(&b)),
                ) else {
                    continue;
                };
                for b in blocks.iter().take(*z + 1).skip(*a) {
                    if let Some(w) = w {
                        width_of.insert(b.node, w);
                    }
                }
            }
            if let Some(last) = blocks.last()
                && last.kind == BlockKind::Section
                && let Some(w) = sections.last().and_then(|s| s.text_width)
            {
                width_of.insert(last.node, w);
            }
        }
        let page_width = first_width.unwrap_or(451.3);
        let mut next_width: HashMap<NodeId, f64> = HashMap::new();
        {
            let blocks = v.blocks();
            let node_of: HashMap<_, _> = blocks.iter().map(|b| (b.id, b.node)).collect();
            for w in v.sections().windows(2) {
                let Some(last) = w[0].last_block else {
                    continue;
                };
                if let (Some(&node), Some(next)) =
                    (node_of.get(&last), w[1].text_width.filter(|x| *x > 36.0))
                {
                    next_width.insert(node, next);
                }
            }
        }
        let mut parts: Vec<String> = stories.iter().map(|(p, _)| p.clone()).collect();
        if let Ok(rels) = doc.relationships(&main) {
            for r in rels {
                if r.kind.ends_with("/numbering")
                    && let Some(p) = r.part
                    && !parts.contains(&p)
                {
                    parts.push(p);
                }
            }
        }
        let ids = Ids::collect(doc, &parts, super::ids::seed(doc))?;
        let notes_part = stories
            .iter()
            .find(|(_, k)| *k == StoryKind::Footnote)
            .map(|(p, _)| p.clone());
        Ok(SessionState {
            main,
            stories,
            book: StyleBook::new(styles, styles_part),
            ids,
            labels,
            bookmarks,
            lists: Lists::new(numbering),
            media: Media::default(),
            rels: HashMap::new(),
            rels_undo: Vec::new(),
            notes_part,
            next_note: 0,
            para_parts: HashMap::new(),
            width_of,
            next_width,
            page_width,
            pending_nodes: Vec::new(),
            pending_deleted: Vec::new(),
            fields_dirty: false,
            doc_has_fields,
        })
    }

    fn begin_checkpoint(&mut self) -> StateCheckpoint {
        self.media.begin_checkpoint();
        self.rels_undo.clear();
        StateCheckpoint {
            ids: self.ids.begin_checkpoint(),
            book: self.book.begin_call(),
            lists: self.lists.checkpoint(),
            notes_part: self.notes_part.clone(),
            next_note: self.next_note,
            stories_len: self.stories.len(),
            pending_nodes_len: self.pending_nodes.len(),
            pending_deleted_len: self.pending_deleted.len(),
            fields_dirty: self.fields_dirty,
            doc_has_fields: self.doc_has_fields,
            added_labels: Vec::new(),
            removed_labels: Vec::new(),
            added_bookmarks: Vec::new(),
            removed_bookmarks: Vec::new(),
            added_widths: Vec::new(),
        }
    }

    fn commit_checkpoint(&mut self) {
        self.ids.commit_checkpoint();
        self.book.commit_call();
        self.media.commit_checkpoint();
        self.rels_undo.clear();
    }

    fn rollback_checkpoint(&mut self, cp: StateCheckpoint) {
        self.ids.rollback_checkpoint(cp.ids);
        self.book.rollback_call(cp.book);
        self.lists.rollback(cp.lists);
        self.media.rollback_checkpoint();
        for (src, old_next, key) in self.rels_undo.drain(..).rev() {
            if let Some((next, known)) = self.rels.get_mut(&src) {
                *next = old_next;
                known.remove(&key);
            }
        }
        self.notes_part = cp.notes_part;
        self.next_note = cp.next_note;
        self.stories.truncate(cp.stories_len);
        self.pending_nodes.truncate(cp.pending_nodes_len);
        self.pending_deleted.truncate(cp.pending_deleted_len);
        self.fields_dirty = cp.fields_dirty;
        self.doc_has_fields = cp.doc_has_fields;
        for k in cp.added_labels {
            self.labels.remove(&k);
        }
        for (k, v) in cp.removed_labels {
            self.labels.insert(k, v);
        }
        for k in cp.added_bookmarks {
            self.bookmarks.remove(&k);
        }
        for k in cp.removed_bookmarks {
            self.bookmarks.insert(k);
        }
        for n in cp.added_widths {
            self.width_of.remove(&n);
        }
    }

    /// Inserts blocks at one or more places without updating field results yet.
    /// Rolls back via the undo record if any step fails.
    pub(crate) fn insert_all(
        &mut self,
        doc: &mut Document,
        items: &[(Place, &[Block])],
        opts: &WriteOptions,
    ) -> Result<Inserted, Error> {
        self.insert_all_with_flush(doc, items, opts, false)
    }

    /// Inserts blocks at one or more places, optionally flushing pending field
    /// updates inside the same undo transaction so a flush failure rolls back
    /// the insertion as well.
    pub(crate) fn insert_all_with_flush(
        &mut self,
        doc: &mut Document,
        items: &[(Place, &[Block])],
        opts: &WriteOptions,
        flush: bool,
    ) -> Result<Inserted, Error> {
        for (i, (_, blocks)) in items.iter().enumerate() {
            let c = Content {
                blocks: blocks.to_vec(),
                table_styles: if i == 0 {
                    opts.table_styles.clone()
                } else {
                    vec![]
                },
            };
            c.check(&opts.limits)?;
        }
        let had_notes = self.notes_part.is_some();
        doc.begin_undo();
        let mut cp = self.begin_checkpoint();
        let res = self
            .insert_all_inner(doc, items, opts, &mut cp)
            .and_then(|mut out| {
                if flush {
                    out.renumbered = self.flush_fields_inner(doc)?;
                }
                Ok(out)
            });
        match res {
            Ok(out) => {
                doc.commit_undo();
                if !had_notes && let Some(p) = self.notes_part.clone() {
                    self.stories.push((p, StoryKind::Footnote));
                }
                self.commit_checkpoint();
                Ok(out)
            }
            Err(e) => {
                doc.rollback_undo();
                self.rollback_checkpoint(cp);
                Err(e)
            }
        }
    }

    fn insert_all_inner(
        &mut self,
        doc: &mut Document,
        items: &[(Place, &[Block])],
        opts: &WriteOptions,
        cp: &mut StateCheckpoint,
    ) -> Result<Inserted, Error> {
        // Resolve every place before the first change.
        let mut targets = vec![];
        for (p, _) in items {
            targets.push(place::resolve(doc, &self.stories, *p)?);
        }
        // Check content-control protection before any mutation.
        for t in &targets {
            let tree = doc.xml(&t.part)?;
            match t.anchor {
                Anchor::Replace(node) => {
                    super::protect::check_node_edit(
                        tree,
                        node,
                        &opts.protected_prefixes,
                        opts.allow_protected,
                    )?;
                }
                Anchor::Before(node) | Anchor::After(node) => {
                    super::protect::check_sibling_insert(
                        tree,
                        node,
                        &opts.protected_prefixes,
                        opts.allow_protected,
                    )?;
                }
                Anchor::Append => {
                    super::protect::check_sibling_insert(
                        tree,
                        t.container,
                        &opts.protected_prefixes,
                        opts.allow_protected,
                    )?;
                }
            }
        }
        // A place inside a subtree another place replaces would be written
        // into the detached subtree.
        for (i, a) in targets.iter().enumerate() {
            let Anchor::Replace(x) = a.anchor else {
                continue;
            };
            for (j, b) in targets.iter().enumerate() {
                if i == j || b.part != a.part {
                    continue;
                }
                let node = match b.anchor {
                    Anchor::Before(n) | Anchor::After(n) | Anchor::Replace(n) => n,
                    Anchor::Append => continue,
                };
                let t = doc.xml(&b.part)?;
                let mut cur = t.parent(node)?;
                while let Some(c) = cur {
                    if c == x {
                        return Err(Error::Invalid(
                            "two places overlap: one replaces a block that holds another place"
                                .into(),
                        ));
                    }
                    cur = t.parent(c)?;
                }
            }
        }
        // Untracked replacements detach their target subtrees, so remove any
        // bookmarks and main-story labels inside them before registering new
        // labels (allowing a replaced label to be reused in the same or a later
        // call, and restoring them on rollback). Tracked replacements keep the
        // deleted block in the tree, so their bookmarks stay reserved.
        if opts.track.is_none() {
            for t in &targets {
                let Anchor::Replace(replaced) = t.anchor else {
                    continue;
                };
                let names = subtree_bookmarks(doc.xml(&t.part)?, replaced)?;
                for name in names {
                    let bm_low = name.to_lowercase();
                    if self.bookmarks.remove(&bm_low) {
                        cp.removed_bookmarks.push(bm_low);
                    }
                    if t.story == StoryKind::Main
                        && let Some(l) = name.strip_prefix("_Ref_")
                    {
                        let key = l.to_lowercase();
                        if let Some(old) = self.labels.remove(&key) {
                            cp.removed_labels.push((key, old));
                        }
                    }
                }
            }
        }
        // The labels of the content, before anything is written, so that a
        // reference may come before its target.
        let mut defined = vec![];
        for (_, blocks) in items {
            content_labels(blocks, &mut defined);
        }
        let mut given = HashSet::new();
        let mut call_labels: Vec<(String, String)> = Vec::new();
        for (l, kind) in defined {
            check_label(&l).map_err(Error::Invalid)?;
            let key = l.to_lowercase();
            if !given.insert(key.clone()) {
                return Err(Error::Invalid(format!(
                    "the label {l:?} is given twice in the content"
                )));
            }
            if self.labels.contains_key(&key) {
                return Err(Error::Invalid(format!(
                    "the label {l:?} is already in the document (bookmark _Ref_{l})"
                )));
            }
            let bookmark = format!("_Ref_{l}");
            let bm_low = bookmark.to_lowercase();
            if self.bookmarks.insert(bm_low.clone()) {
                cp.added_bookmarks.push(bm_low);
            }
            cp.added_labels.push(key.clone());
            call_labels.push((l.clone(), bookmark.clone()));
            self.labels.insert(
                key,
                Label {
                    bookmark,
                    name: l,
                    kind,
                },
            );
        }
        // Where empty replacements in the body delete: the node after each
        // deleted one, past which the field scan renumbers.
        let mut deleted: Vec<NodeId> = vec![];
        {
            let xml = doc.xml(&self.main)?;
            if let Some(body) = xml.child(xml.root_element(), Some(W), "body")? {
                let anchors: HashSet<NodeId> = targets
                    .iter()
                    .zip(items)
                    .filter(|(t, (_, blocks))| {
                        blocks.is_empty()
                            && t.story == StoryKind::Main
                            && t.container == body
                            && matches!(t.anchor, Anchor::Replace(_))
                    })
                    .map(|(t, _)| match t.anchor {
                        Anchor::Replace(x) => x,
                        _ => unreachable!("filtered to replacements"),
                    })
                    .collect();
                if !anchors.is_empty() {
                    let kids: Vec<NodeId> = xml.elements(body)?.collect();
                    let mut armed = false;
                    for k in kids {
                        if armed {
                            deleted.push(k);
                            armed = false;
                        }
                        if anchors.contains(&k) {
                            armed = true;
                        }
                    }
                }
            }
        }
        let mut s = Session {
            state: self,
            opts,
            lead: None,
            table_styles: vec![],
        };
        let mut pending: Vec<(&Target, Vec<NodeId>, bool, f64)> = vec![];
        let mut touched_fields = !deleted.is_empty();
        for (t, (_, blocks)) in targets.iter().zip(items) {
            if t.story == StoryKind::Main {
                if has_fields_or_labels(blocks) {
                    s.doc_has_fields = true;
                    touched_fields = true;
                } else if s.doc_has_fields || matches!(t.anchor, Anchor::Replace(_)) {
                    touched_fields = true;
                }
            }
            let para_ids = match s.para_parts.get(&t.part) {
                Some(b) => *b,
                None => {
                    let b = ignorable_w14(doc.xml(&t.part)?)?;
                    s.para_parts.insert(t.part.clone(), b);
                    b
                }
            };
            let width = t
                .cell_width
                .map(|w| (w - 10.8).max(36.0))
                .or_else(|| {
                    if let (Anchor::After(n), Some(top)) = (t.anchor, t.top)
                        && n == top
                        && let Some(w) = s.next_width.get(&n).copied()
                    {
                        return Some(w);
                    }
                    t.top.and_then(|n| s.width_of.get(&n).copied())
                })
                .unwrap_or(s.page_width);
            let ctx = Ctx {
                part: t.part.clone(),
                story: t.story,
                in_cell: t.in_cell,
                in_box: t.in_box,
                width,
                para_ids,
                text: if t.in_cell {
                    Role::TableText
                } else {
                    match t.story {
                        StoryKind::Footnote | StoryKind::Endnote => Role::FootnoteText,
                        _ => Role::Body,
                    }
                },
                align: None,
                decimal: None,
                place: t.name(),
            };
            let mut xml = String::new();
            for (i, b) in blocks.iter().enumerate() {
                xml.push_str(&s.block(doc, b, &ctx, &format!("blocks[{i}]"))?);
            }
            let nodes = doc
                .xml(&t.part)?
                .parse_fragment(&xml, crate::content::RAW_PREFIXES)?;
            pending.push((t, nodes, para_ids, width));
        }
        let put_items: Vec<(&Target, &[NodeId], bool)> = pending
            .iter()
            .map(|(t, n, p, _)| (*t, n.as_slice(), *p))
            .collect();
        put(doc, &put_items, &mut s.ids, opts.track.as_ref())?;
        let table_styles = std::mem::take(&mut s.table_styles);
        let roles = s.book.sources();
        let styles_added = s.book.added_names.clone();
        let state = s.state;
        // Record section widths for newly inserted top-level body blocks, and
        // track main-body nodes for deferred field updates.
        let mut out_nodes = Vec::with_capacity(pending.len());
        for (t, nodes, _, width) in pending {
            if t.story == StoryKind::Main {
                if !t.in_cell && !t.in_box {
                    for &n in &nodes {
                        state.width_of.insert(n, width);
                        cp.added_widths.push(n);
                    }
                }
                if touched_fields {
                    state.pending_nodes.extend(nodes.iter().copied());
                }
            }
            out_nodes.push(nodes);
        }
        if touched_fields {
            state.fields_dirty = true;
            state.pending_deleted.extend(deleted);
        }
        call_labels.sort();
        Ok(Inserted {
            nodes: out_nodes,
            roles,
            styles_added,
            table_styles,
            labels: call_labels,
            renumbered: 0,
        })
    }

    /// Updates deferred `SEQ` and `REF` field results in one pass over the
    /// body, returning how many fields outside the insertions changed.
    pub(crate) fn flush_fields(&mut self, doc: &mut Document) -> Result<usize, Error> {
        if !self.fields_dirty {
            return Ok(0);
        }
        doc.begin_undo();
        match self.flush_fields_inner(doc) {
            Ok(n) => {
                doc.commit_undo();
                Ok(n)
            }
            Err(e) => {
                doc.rollback_undo();
                Err(e)
            }
        }
    }

    /// Runs the field update pass inside the caller's active undo transaction.
    fn flush_fields_inner(&mut self, doc: &mut Document) -> Result<usize, Error> {
        if !self.fields_dirty {
            return Ok(0);
        }
        let nodes = [self.pending_nodes.clone()];
        let n = super::fields::update(doc, self, &nodes, &self.pending_deleted)?;
        self.pending_nodes.clear();
        self.pending_deleted.clear();
        self.fields_dirty = false;
        Ok(n)
    }

    pub(crate) fn ensure_table_style(
        &mut self,
        doc: &mut Document,
        style: &TableStyle,
    ) -> Result<String, Error> {
        doc.begin_undo();
        let cp = self.begin_checkpoint();
        let res = match style {
            TableStyle::Named(name) => {
                self.book
                    .table_style(doc, &[], name, &mut |doc, src, kind, target| {
                        super::build::rel_in(
                            &mut self.rels,
                            &mut self.rels_undo,
                            doc,
                            src,
                            kind,
                            target,
                        )
                    })
            }
            TableStyle::Defined(def) => self.book.table_style(
                doc,
                &[def.as_ref().clone()],
                &def.name,
                &mut |doc, src, kind, target| {
                    super::build::rel_in(
                        &mut self.rels,
                        &mut self.rels_undo,
                        doc,
                        src,
                        kind,
                        target,
                    )
                },
            ),
        };
        match res {
            Ok(id) => {
                doc.commit_undo();
                self.commit_checkpoint();
                Ok(id)
            }
            Err(e) => {
                doc.rollback_undo();
                self.rollback_checkpoint(cp);
                Err(e)
            }
        }
    }
}

/// A long-lived editing session over a [`Document`].
///
/// Repeated insertions through one `EditSession` keep the ID allocator,
/// style and numbering books, bookmark/label index and section widths in
/// memory instead of scanning the document on every call. Caption numbers
/// (`SEQ`) and cross-references (`REF`) update lazily in one pass on
/// [`save`](Self::save), [`to_bytes`](Self::to_bytes),
/// [`views`](Self::views), [`flush_fields`](Self::flush_fields), or
/// [`into_document`](Self::into_document). A failed call rolls back only
/// that call's edits via an undo log without snapshotting the document.
pub struct EditSession {
    doc: Document,
    state: Option<SessionState>,
}

impl std::fmt::Debug for EditSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EditSession")
            .field("main", &self.doc.main_part())
            .field("active", &self.state.is_some())
            .finish()
    }
}

impl EditSession {
    /// Starts an edit session over an existing [`Document`].
    pub fn new(doc: Document) -> EditSession {
        EditSession { doc, state: None }
    }

    /// Opens a `.docx`, `.docm`, `.dotx` or `.dotm` file as an edit session.
    pub fn open(path: impl AsRef<Path>) -> Result<EditSession, Error> {
        Ok(EditSession::new(Document::open(path)?))
    }

    /// Opens a file with the given [`Limits`] as an edit session.
    pub fn open_with_limits(path: impl AsRef<Path>, limits: Limits) -> Result<EditSession, Error> {
        Ok(EditSession::new(Document::open_with_limits(path, limits)?))
    }

    /// Reads a document from bytes as an edit session.
    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Result<EditSession, Error> {
        Ok(EditSession::new(Document::from_bytes(bytes)?))
    }

    /// Inserts blocks at one [`Place`]. Field results update lazily; call
    /// [`flush_fields`](Self::flush_fields), [`views`](Self::views) or
    /// [`save`](Self::save) to materialize them.
    pub fn insert(
        &mut self,
        place: Place,
        blocks: &[Block],
        opts: &WriteOptions,
    ) -> Result<Inserted, Error> {
        self.insert_all(&[(place, blocks)], opts)
    }

    /// Inserts blocks at several places in one call.
    pub fn insert_all(
        &mut self,
        items: &[(Place, &[Block])],
        opts: &WriteOptions,
    ) -> Result<Inserted, Error> {
        if self.state.is_none() {
            self.state = Some(SessionState::new(&mut self.doc)?);
        }
        let state = self.state.as_mut().expect("initialized above");
        state.insert_all(&mut self.doc, items, opts)
    }

    /// Adds a table style, or finds one the document has, and returns its id.
    pub fn ensure_table_style(&mut self, style: &TableStyle) -> Result<String, Error> {
        if self.state.is_none() {
            self.state = Some(SessionState::new(&mut self.doc)?);
        }
        let state = self.state.as_mut().expect("initialized above");
        state.ensure_table_style(&mut self.doc, style)
    }

    /// Applies any pending caption (`SEQ`) and cross-reference (`REF`) field
    /// updates in one pass over the body.
    pub fn flush_fields(&mut self) -> Result<usize, Error> {
        let Some(state) = self.state.as_mut() else {
            return Ok(0);
        };
        state.flush_fields(&mut self.doc)
    }

    /// Flushes any pending edits and recomputes every non-layout field result
    /// across the document (`SEQ`, `REF`, `NOTEREF`, `STYLEREF`, and `TOC`).
    pub fn update_fields(&mut self) -> Result<usize, Error> {
        self.flush_fields()?;
        let changed = self.doc.update_fields()?;
        if changed > 0 && self.state.take().is_some() {
            self.doc.writes += 1;
        }
        Ok(changed)
    }

    /// True if pending insertions have not yet updated field results.
    pub fn has_pending_fields(&self) -> bool {
        self.state.as_ref().is_some_and(|s| s.fields_dirty)
    }

    /// Flushes any pending field updates and returns the document's views.
    pub fn views(&mut self) -> Result<&Views, Error> {
        self.flush_fields()?;
        self.doc.views()
    }

    /// Flushes any pending field updates and writes the document to `path`.
    pub fn save(&mut self, path: impl AsRef<Path>) -> Result<(), Error> {
        self.flush_fields()?;
        self.doc.save(path)
    }

    /// Flushes any pending field updates and returns the `.docx` bytes.
    pub fn to_bytes(&mut self) -> Result<Vec<u8>, Error> {
        self.flush_fields()?;
        self.doc.to_bytes()
    }

    /// Flushes any pending field updates and returns the underlying [`Document`].
    pub fn into_document(mut self) -> Result<Document, Error> {
        self.flush_fields()?;
        if self.state.is_some() {
            self.doc.writes += 1;
        }
        Ok(self.doc)
    }

    /// Read-only access to the underlying [`Document`].
    pub fn document(&self) -> &Document {
        &self.doc
    }

    /// Flushes pending field updates, drops the cached session indices so
    /// external edits are seen on the next insertion, and returns mutable
    /// access to the underlying [`Document`].
    pub fn document_mut(&mut self) -> Result<&mut Document, Error> {
        self.flush_fields()?;
        if self.state.take().is_some() {
            self.doc.writes += 1;
        }
        Ok(&mut self.doc)
    }
}

/// Runs a single-call insertion as a one-call session, flushing fields
/// inside the same undo transaction before returning.
pub(crate) fn run(
    doc: &mut Document,
    items: &[(Place, &[Block])],
    opts: &WriteOptions,
) -> Result<Inserted, Error> {
    let mut state = SessionState::new(doc)?;
    let out = state.insert_all_with_flush(doc, items, opts, true)?;
    doc.writes += 1;
    Ok(out)
}

/// Collects every `w:bookmarkStart` name inside the subtree rooted at `root`.
fn subtree_bookmarks(tree: &Tree, root: NodeId) -> Result<Vec<String>, Error> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if tree.is(node, Some(W), "bookmarkStart")?
            && let Some(name) = tree.attribute(node, Some(W), "name")?
        {
            out.push(name.to_string());
        }
        for child in tree.elements(node)? {
            stack.push(child);
        }
    }
    Ok(out)
}

/// Puts the parsed blocks at their places: in one pass over the children
/// of each container, so that many places cost no more than one. A
/// container that must end with a paragraph (a cell, a note, a header, a
/// text box) gets an empty one if the new blocks leave it without.
///
/// With a track record, a replaced block stays as a tracked deletion and
/// the new blocks follow it as a tracked insertion.
fn put(
    doc: &mut Document,
    pending: &[(&Target, &[NodeId], bool)],
    ids: &mut Ids,
    track: Option<&super::Track>,
) -> Result<(), Error> {
    type Edits = HashMap<NodeId, (Vec<NodeId>, Vec<NodeId>, bool)>;
    type Group = ((String, NodeId), Edits, Vec<NodeId>, bool);
    let mut groups: Vec<Group> = vec![];
    let mut index: HashMap<(String, NodeId), usize> = HashMap::new();
    let mut replaced: HashSet<(String, NodeId)> = HashSet::new();
    let mut marked: Vec<(String, NodeId)> = vec![];
    for (t, nodes, para_ids) in pending {
        let key = (t.part.clone(), t.container);
        let g = *index.entry(key.clone()).or_insert_with(|| {
            groups.push((key, HashMap::new(), vec![], *para_ids));
            groups.len() - 1
        });
        let (_, edits, appends, _) = &mut groups[g];
        match t.anchor {
            Anchor::Before(a) => edits.entry(a).or_default().0.extend_from_slice(nodes),
            Anchor::After(a) => edits.entry(a).or_default().1.extend_from_slice(nodes),
            Anchor::Replace(a) => {
                if !replaced.insert((t.part.clone(), a)) {
                    return Err(Error::Invalid("two places replace the same block".into()));
                }
                let e = edits.entry(a).or_default();
                if track.is_some() {
                    e.1.extend_from_slice(nodes);
                    marked.push((t.part.clone(), a));
                } else {
                    e.0.extend_from_slice(nodes);
                    e.2 = true;
                }
            }
            Anchor::Append => appends.extend_from_slice(nodes),
        }
    }
    if let Some(track) = track {
        for (part, node) in &marked {
            super::revise::mark_deleted(doc.xml(part)?, *node, track, ids)?;
        }
    }
    for ((part, container), edits, appends, para_ids) in groups {
        let tree = doc.xml(&part)?;
        if !edits.is_empty() {
            tree.splice(container, &edits)?;
        }
        for n in appends {
            tree.append(container, n)?;
        }
        let needs_paragraph = !tree.is(container, Some(W), "body")?
            && !tree.is(container, Some(W), "sdtContent")?
            && !tree.is(container, Some(W), "customXml")?;
        if needs_paragraph {
            let last = tree.last_element(container)?;
            let ends_in_p = match last {
                Some(l) => tree.is(l, Some(W), "p")?,
                None => false,
            };
            if !ends_in_p {
                let id = if para_ids {
                    format!(" w14:paraId=\"{:08X}\"", ids.para())
                } else {
                    String::new()
                };
                let p =
                    tree.parse_fragment(&format!("<w:p{id}/>"), crate::content::RAW_PREFIXES)?;
                for n in p {
                    tree.append(container, n)?;
                }
            }
        }
    }
    Ok(())
}
