//! Atomic operations runner (`apply`) and template filling (`fill`).
//!
//! `apply` executes a JSON list of document operations all-or-nothing: every
//! target, protection rule, foreign pending-revision rule, and structural
//! boundary rule is checked, and if any operation fails the document is
//! restored to its exact starting state.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::content::{Block as ContentBlock, Content};
use crate::pack::{CheckFinding, FieldPart, Pack};
use crate::view::{Block, BlockId, BlockKind, Inline, Locator, StoryKind, Views};
use crate::writer::protect::{self, ProtectionOptions};
use crate::writer::revise::{self, ReplaceOptions};
use crate::xml::{NodeId, Tree};
use crate::{Document, Error, Place, Track, WriteOptions, ns};

const W: &str = ns::W;

/// A JSON locator object, e.g. `{"label": "tab-sites"}` or `{"block": "p:0A1B2C3D"}`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JsonLocator {
    /// A block id (`p:HEX`, `t:HEX`, or `#INDEX`).
    #[serde(default)]
    pub block: Option<String>,
    /// A bookmark name.
    #[serde(default)]
    pub bookmark: Option<String>,
    /// A heading's text.
    #[serde(default)]
    pub heading: Option<String>,
    /// A placeholder name (without braces).
    #[serde(default)]
    pub placeholder: Option<String>,
    /// A unique text substring.
    #[serde(default)]
    pub text: Option<String>,
    /// A caption/heading/equation label (`_Ref_<label>`).
    #[serde(default)]
    pub label: Option<String>,
}

impl JsonLocator {
    /// Converts this JSON locator into an engine [`Locator`].
    pub fn to_locator(&self) -> Result<Locator, Error> {
        let count = usize::from(self.block.is_some())
            + usize::from(self.bookmark.is_some())
            + usize::from(self.heading.is_some())
            + usize::from(self.placeholder.is_some())
            + usize::from(self.text.is_some())
            + usize::from(self.label.is_some());
        if count != 1 {
            return Err(Error::Invalid(
                "locator must specify exactly one of: block, bookmark, heading, placeholder, text, label"
                    .into(),
            ));
        }
        if let Some(b) = &self.block {
            let id: BlockId = b.parse()?;
            Ok(Locator::block(id))
        } else if let Some(bm) = &self.bookmark {
            Locator::bookmark(bm)
        } else if let Some(h) = &self.heading {
            Locator::heading(h)
        } else if let Some(p) = &self.placeholder {
            Locator::placeholder(p)
        } else if let Some(t) = &self.text {
            Locator::text(t)
        } else if let Some(l) = &self.label {
            Locator::label(l)
        } else {
            unreachable!()
        }
    }

    /// Returns `true` if this locator uses an `#index` block id.
    pub fn uses_index_id(&self) -> bool {
        self.block
            .as_deref()
            .and_then(|s| s.parse::<BlockId>().ok())
            .is_some_and(|id| matches!(id, BlockId::Index(_)))
    }
}

/// Content supplied to `replace` or `insert` in an operations file.
#[derive(Debug, Clone)]
pub enum ContentSpec {
    /// Inline Typst source string.
    Typst(String),
    /// Path to a Typst file, relative to the operations file.
    TypstFile(PathBuf),
    /// Path to a content JSON file, relative to the operations file.
    ContentFile(PathBuf),
    /// Inline content model (blocks + optional table styles).
    Inline(Content),
}

impl<'de> Deserialize<'de> for ContentSpec {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        let Some(obj) = value.as_object() else {
            return Err(serde::de::Error::custom(
                "content must be a JSON object (typst, typst_file, file, blocks, or table)",
            ));
        };
        if let Some(t) = obj.get("typst") {
            let s = t
                .as_str()
                .ok_or_else(|| serde::de::Error::custom("content.typst must be a string"))?;
            return Ok(ContentSpec::Typst(s.to_string()));
        }
        if let Some(tf) = obj.get("typst_file") {
            let s = tf
                .as_str()
                .ok_or_else(|| serde::de::Error::custom("content.typst_file must be a string"))?;
            return Ok(ContentSpec::TypstFile(PathBuf::from(s)));
        }
        if let Some(f) = obj.get("file") {
            let s = f
                .as_str()
                .ok_or_else(|| serde::de::Error::custom("content.file must be a string"))?;
            return Ok(ContentSpec::ContentFile(PathBuf::from(s)));
        }
        if obj.contains_key("blocks") {
            let bytes = serde_json::to_vec(&value).map_err(serde::de::Error::custom)?;
            let c = Content::from_json(&bytes).map_err(serde::de::Error::custom)?;
            return Ok(ContentSpec::Inline(c));
        }
        if let Some(tbl_val) = obj.get("table") {
            let Some(mut tbl_obj) = tbl_val.as_object().cloned() else {
                return Err(serde::de::Error::custom(
                    "content.table must be a JSON object",
                ));
            };
            tbl_obj.insert(
                "type".to_string(),
                serde_json::Value::String("table".to_string()),
            );
            let wrapped = serde_json::json!({ "blocks": [serde_json::Value::Object(tbl_obj)] });
            let bytes = serde_json::to_vec(&wrapped).map_err(serde::de::Error::custom)?;
            let c = Content::from_json(&bytes).map_err(serde::de::Error::custom)?;
            return Ok(ContentSpec::Inline(c));
        }
        if let Some(text_val) = obj.get("text") {
            let s = text_val
                .as_str()
                .ok_or_else(|| serde::de::Error::custom("content.text must be a string"))?;
            return Ok(ContentSpec::Inline(Content {
                blocks: vec![ContentBlock::Paragraph {
                    style: obj
                        .get("style")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    align: None,
                    content: vec![crate::content::Inline::text(s)],
                }],
                table_styles: Vec::new(),
            }));
        }
        Err(serde::de::Error::custom(
            "content must specify one of: typst, typst_file, file, blocks, table, or text",
        ))
    }
}

/// Cell grid payload for `set_cells`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CellTable {
    /// Replacement cell text by row and column.
    pub rows: Vec<Vec<String>>,
    /// Starting row index in the target table (default 0).
    #[serde(default)]
    pub start_row: usize,
    /// Starting column index in the target table (default 0).
    #[serde(default)]
    pub start_col: usize,
}

/// One operation in an `apply` file.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Operation {
    /// Update cells in an existing table; only differing cells change.
    SetCells {
        /// Table locator (label, block id, etc.).
        target: JsonLocator,
        /// Replacement cell values.
        table: CellTable,
    },
    /// Replace a target block with new content.
    Replace {
        /// Target block locator.
        target: JsonLocator,
        /// Replacement content.
        content: ContentSpec,
    },
    /// Insert content before, after, at a placeholder, or at the end.
    Insert {
        /// Insert before this locator.
        #[serde(default)]
        before: Option<Box<JsonLocator>>,
        /// Insert after this locator.
        #[serde(default)]
        after: Option<Box<JsonLocator>>,
        /// Fill a placeholder (replaces the paragraph holding `{{name}}`).
        #[serde(default)]
        at: Option<Box<JsonLocator>>,
        /// Insert at the end of the body.
        #[serde(default)]
        end: Option<bool>,
        /// Content to insert.
        content: ContentSpec,
    },
    /// Replace literal text in a target block (or whole document if omitted).
    ReplaceText {
        /// Optional target block locator; omit to sweep all non-comment stories.
        #[serde(default)]
        target: Option<JsonLocator>,
        /// Literal text to find.
        find: String,
        /// Replacement text.
        with: String,
    },
    /// Update the caption text of a table or figure, preserving its `SEQ` field.
    SetCaption {
        /// Table, figure, or label locator.
        target: JsonLocator,
        /// New caption text after the number and separator.
        caption: String,
    },
    /// Replace an embedded figure image with a file of the same kind.
    ReplaceImage {
        /// Figure or label locator.
        target: JsonLocator,
        /// Path to the replacement image file.
        file: PathBuf,
    },
    /// Delete a target block (tracked deletion when `track: true`).
    Delete {
        /// Target block locator.
        target: JsonLocator,
    },
    /// Recompute all non-layout fields (`SEQ`, `REF`, `NOTEREF`, `STYLEREF`, `TOC`).
    UpdateFields {},
}

fn default_true() -> bool {
    true
}

/// Top-level JSON structure for `tabellion apply`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyFile {
    /// Revision author. Required when `track` is `true` unless the pack supplies `[tracking].author`.
    #[serde(default)]
    pub author: Option<String>,
    /// Whether edits are written as tracked changes (default `true`).
    #[serde(default = "default_true")]
    pub track: bool,
    /// Allow editing protected content controls and protected pack kinds (default `false`).
    #[serde(default)]
    pub allow_protected: bool,
    /// Optional expected SHA-256 of the input document; required if any locator uses `#index`.
    #[serde(default)]
    pub sha256: Option<String>,
    /// Optional path to a pack TOML file, resolved relative to the operations file.
    #[serde(default)]
    pub pack: Option<PathBuf>,
    /// Ordered list of operations to apply atomically.
    pub operations: Vec<Operation>,
}

/// A cell skipped by `set_cells`, with the reason it was left unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkippedCell {
    /// Row index (0-based).
    pub row: usize,
    /// Column index (0-based).
    pub col: usize,
    /// Why the cell was left untouched.
    pub reason: String,
}

/// Summary of a single executed operation.
#[derive(Debug, Clone, Serialize)]
pub struct OpReport {
    /// Operation index (0-based).
    pub index: usize,
    /// Operation name.
    pub op: &'static str,
    /// Number of items changed (cells, blocks, matches, fields).
    pub changed: usize,
    /// Cells left untouched by `set_cells`, with reasons.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedCell>,
}

/// Report returned by [`apply`].
#[derive(Debug, Clone, Serialize)]
pub struct ApplyReport {
    /// Per-operation summaries.
    pub operations: Vec<OpReport>,
}

/// Callback interface for evaluating Typst source (inline or file) into [`Content`].
///
/// `nebu-docx` does not depend on `tabellion-typst`; callers that support Typst
/// pass an implementation backed by `tabellion_typst::eval`.
pub trait TypstEvaluator {
    /// Evaluates inline Typst source with optional base directory for file resolution.
    fn eval_inline(&self, source: &str, base_dir: Option<&Path>) -> Result<Content, Error>;
    /// Evaluates a Typst file on disk (root-confined to its directory).
    fn eval_file(&self, path: &Path) -> Result<Content, Error>;
}

/// A no-op evaluator that refuses Typst inputs when no Typst runtime is wired.
pub struct NoTypst;

impl TypstEvaluator for NoTypst {
    fn eval_inline(&self, _source: &str, _base_dir: Option<&Path>) -> Result<Content, Error> {
        Err(Error::Unsupported(
            "Typst content requires the tabellion-typst evaluator".into(),
        ))
    }

    fn eval_file(&self, _path: &Path) -> Result<Content, Error> {
        Err(Error::Unsupported(
            "Typst file content requires the tabellion-typst evaluator".into(),
        ))
    }
}

/// Options for [`apply`].
pub struct ApplyOptions<'a> {
    /// Base directory for resolving relative paths in `ops.json`.
    pub base_dir: Option<&'a Path>,
    /// Optional pack overriding `ApplyFile.pack`.
    pub pack: Option<&'a Pack>,
    /// Evaluator for Typst content.
    pub typst: &'a dyn TypstEvaluator,
}

/// Executes an [`ApplyFile`] against `doc` atomically.
///
/// If any validation or operation fails, `doc` is restored to its exact
/// pre-call snapshot and an error is returned.
pub fn apply(
    doc: &mut Document,
    spec: &ApplyFile,
    opts: &ApplyOptions<'_>,
) -> Result<ApplyReport, Error> {
    // 1. Validate SHA-256 and #index guard before touching anything.
    let uses_index = spec.operations.iter().any(op_uses_index);
    if uses_index && spec.sha256.is_none() {
        return Err(Error::Invalid(
            "operations using #index block ids require top-level \"sha256\" matching the document"
                .into(),
        ));
    }
    if let Some(expected) = &spec.sha256 {
        let actual = doc.sha256();
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(Error::Invalid(format!(
                "document SHA-256 mismatch: expected {expected}, got {actual}"
            )));
        }
    }

    // 2. Load pack if specified in ApplyFile and not overridden by CLI.
    let loaded_pack = match (opts.pack, &spec.pack) {
        (Some(_), _) => None,
        (None, Some(rel)) => {
            let path = resolve_path(opts.base_dir, rel);
            Some(Pack::from_file(&path)?)
        }
        (None, None) => None,
    };
    let pack = opts.pack.or(loaded_pack.as_ref());

    // 3. Determine tracking stamp.
    let track = if spec.track {
        let author = spec
            .author
            .as_deref()
            .or_else(|| pack.and_then(|p| p.tracking.author.as_deref()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                Error::Invalid("tracked apply requires \"author\" (or set \"track\": false)".into())
            })?;
        Some(Track::now(author))
    } else {
        None
    };

    let protected_prefixes: Vec<String> =
        pack.map(|p| p.protect.prefixes.clone()).unwrap_or_default();
    let allow_protected = spec.allow_protected;

    // 4. Snapshot the document for all-or-nothing atomicity.
    let backup = doc.snapshot();
    let result = apply_inner(
        doc,
        &spec.operations,
        pack,
        track.as_ref(),
        allow_protected,
        &protected_prefixes,
        opts.base_dir,
        opts.typst,
    );
    match result {
        Ok(report) => Ok(report),
        Err(err) => {
            doc.restore(backup);
            Err(err)
        }
    }
}

fn op_uses_index(op: &Operation) -> bool {
    match op {
        Operation::SetCells { target, .. }
        | Operation::Replace { target, .. }
        | Operation::SetCaption { target, .. }
        | Operation::ReplaceImage { target, .. }
        | Operation::Delete { target } => target.uses_index_id(),
        Operation::Insert {
            before, after, at, ..
        } => [before.as_deref(), after.as_deref(), at.as_deref()]
            .into_iter()
            .flatten()
            .any(JsonLocator::uses_index_id),
        Operation::ReplaceText { target, .. } => {
            target.as_ref().is_some_and(JsonLocator::uses_index_id)
        }
        Operation::UpdateFields {} => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_inner(
    doc: &mut Document,
    operations: &[Operation],
    pack: Option<&Pack>,
    track: Option<&Track>,
    allow_protected: bool,
    protected_prefixes: &[String],
    base_dir: Option<&Path>,
    typst: &dyn TypstEvaluator,
) -> Result<ApplyReport, Error> {
    let mut reports = Vec::with_capacity(operations.len());
    for (index, op) in operations.iter().enumerate() {
        let report = match op {
            Operation::SetCells { target, table } => {
                let (changed, skipped) = exec_set_cells(
                    doc,
                    target,
                    table,
                    pack,
                    track,
                    allow_protected,
                    protected_prefixes,
                )
                .map_err(|e| op_err(index, "set_cells", e))?;
                OpReport {
                    index,
                    op: "set_cells",
                    changed,
                    skipped,
                }
            }
            Operation::Replace { target, content } => {
                let changed = exec_replace(
                    doc,
                    target,
                    content,
                    pack,
                    track,
                    allow_protected,
                    protected_prefixes,
                    base_dir,
                    typst,
                )
                .map_err(|e| op_err(index, "replace", e))?;
                OpReport {
                    index,
                    op: "replace",
                    changed,
                    skipped: Vec::new(),
                }
            }
            Operation::Insert {
                before,
                after,
                at,
                end,
                content,
            } => {
                let changed = exec_insert(
                    doc,
                    before.as_deref(),
                    after.as_deref(),
                    at.as_deref(),
                    end.unwrap_or(false),
                    content,
                    pack,
                    track,
                    allow_protected,
                    protected_prefixes,
                    base_dir,
                    typst,
                )
                .map_err(|e| op_err(index, "insert", e))?;
                OpReport {
                    index,
                    op: "insert",
                    changed,
                    skipped: Vec::new(),
                }
            }
            Operation::ReplaceText { target, find, with } => {
                let changed = exec_replace_text(
                    doc,
                    target.as_ref(),
                    find,
                    with,
                    pack,
                    track,
                    allow_protected,
                    protected_prefixes,
                )
                .map_err(|e| op_err(index, "replace_text", e))?;
                OpReport {
                    index,
                    op: "replace_text",
                    changed,
                    skipped: Vec::new(),
                }
            }
            Operation::SetCaption { target, caption } => {
                let changed = exec_set_caption(
                    doc,
                    target,
                    caption,
                    pack,
                    track,
                    allow_protected,
                    protected_prefixes,
                )
                .map_err(|e| op_err(index, "set_caption", e))?;
                OpReport {
                    index,
                    op: "set_caption",
                    changed,
                    skipped: Vec::new(),
                }
            }
            Operation::ReplaceImage { target, file } => {
                let changed = exec_replace_image(
                    doc,
                    target,
                    file,
                    pack,
                    allow_protected,
                    protected_prefixes,
                    base_dir,
                )
                .map_err(|e| op_err(index, "replace_image", e))?;
                OpReport {
                    index,
                    op: "replace_image",
                    changed,
                    skipped: Vec::new(),
                }
            }
            Operation::Delete { target } => {
                let changed = exec_delete(
                    doc,
                    target,
                    pack,
                    track,
                    allow_protected,
                    protected_prefixes,
                )
                .map_err(|e| op_err(index, "delete", e))?;
                OpReport {
                    index,
                    op: "delete",
                    changed,
                    skipped: Vec::new(),
                }
            }
            Operation::UpdateFields {} => {
                let changed = doc
                    .update_fields_with_options(&ProtectionOptions {
                        allow_protected,
                        protected_prefixes: protected_prefixes.to_vec(),
                    })
                    .map_err(|e| op_err(index, "update_fields", e))?;
                OpReport {
                    index,
                    op: "update_fields",
                    changed,
                    skipped: Vec::new(),
                }
            }
        };
        reports.push(report);
    }
    Ok(ApplyReport {
        operations: reports,
    })
}

fn op_err(index: usize, op: &str, err: Error) -> Error {
    match err {
        Error::Protected { .. } | Error::ForeignRevision { .. } => err,
        other => Error::Invalid(format!("operation {index} ({op}): {other}")),
    }
}

fn resolve_path(base_dir: Option<&Path>, rel: &Path) -> PathBuf {
    if rel.is_absolute() {
        rel.to_path_buf()
    } else if let Some(dir) = base_dir {
        dir.join(rel)
    } else {
        rel.to_path_buf()
    }
}

fn load_content(
    spec: &ContentSpec,
    base_dir: Option<&Path>,
    typst: &dyn TypstEvaluator,
) -> Result<(Content, Option<PathBuf>), Error> {
    match spec {
        ContentSpec::Typst(src) => {
            let content = typst.eval_inline(src, base_dir)?;
            Ok((content, base_dir.map(Path::to_path_buf)))
        }
        ContentSpec::TypstFile(rel) => {
            let path = resolve_path(base_dir, rel);
            let content = typst.eval_file(&path)?;
            Ok((content, path.parent().map(Path::to_path_buf)))
        }
        ContentSpec::ContentFile(rel) => {
            let path = resolve_path(base_dir, rel);
            let text = std::fs::read_to_string(&path).map_err(|source| Error::Io {
                action: "read",
                path: path.clone(),
                source,
            })?;
            let content = Content::from_json(text.as_bytes())?;
            Ok((content, path.parent().map(Path::to_path_buf)))
        }
        ContentSpec::Inline(c) => Ok((c.clone(), base_dir.map(Path::to_path_buf))),
    }
}

fn build_write_options(
    doc: &mut Document,
    content: &Content,
    files: Option<PathBuf>,
    pack: Option<&Pack>,
    track: Option<&Track>,
    allow_protected: bool,
    protected_prefixes: &[String],
) -> Result<WriteOptions, Error> {
    let mut opts = WriteOptions::for_content(content, files);
    opts.track = track.cloned();
    opts.allow_protected = allow_protected;
    opts.protected_prefixes = protected_prefixes.to_vec();
    if let Some(pack) = pack {
        let styles = doc.views()?.styles().clone();
        opts.roles = pack.resolve_roles(&styles)?;
        opts.captions = pack.captions();
    }
    Ok(opts)
}

/// Checks whether a body block is protected by a pack `[[kind]]` rule (`protect = true`).
fn check_pack_kind_protection(
    doc: &mut Document,
    block_node: NodeId,
    pack: Option<&Pack>,
    allow_protected: bool,
) -> Result<(), Error> {
    if allow_protected {
        return Ok(());
    }
    let Some(pack) = pack else {
        return Ok(());
    };
    let views = doc.views()?;
    let styles = views.styles();
    if let Some(block) = views.blocks().iter().find(|b| b.node == block_node)
        && let Some(kind_name) = pack.protected_kind_for(block, styles)?
    {
        return Err(Error::Protected {
            tag: format!("kind:{kind_name}"),
        });
    }
    Ok(())
}

/// Checks whether `node` (or any descendant) contains a pending revision by
/// an author other than `track.author`.
fn check_foreign_revisions(tree: &Tree, node: NodeId, track: Option<&Track>) -> Result<(), Error> {
    let Some(rev) = track else {
        return Ok(());
    };
    let mut authors = Vec::new();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        let is_rev = tree.is(n, Some(W), "ins")?
            || tree.is(n, Some(W), "del")?
            || tree.is(n, Some(W), "moveFrom")?
            || tree.is(n, Some(W), "moveTo")?;
        if is_rev {
            let author = tree
                .attribute(n, Some(W), "author")?
                .map(std::borrow::Cow::into_owned)
                .unwrap_or_default();
            if author != rev.author {
                let name = if author.is_empty() {
                    "(unknown)".to_string()
                } else {
                    author
                };
                if !authors.contains(&name) {
                    authors.push(name);
                }
            }
        }
        for c in tree.elements(n)? {
            stack.push(c);
        }
    }
    if !authors.is_empty() {
        authors.sort();
        return Err(Error::ForeignRevision { authors });
    }
    Ok(())
}

/// Checks whether `fld_char` lies inside deleted content, `mc:Fallback`, or a
/// nested text box relative to `scope`, so it does not count toward story-level
/// complex field depth.
fn fld_char_excluded(tree: &Tree, scope: NodeId, fld_char: NodeId) -> Result<bool, Error> {
    const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
    let mut cur = tree.parent(fld_char)?;
    while let Some(a) = cur {
        if a == scope {
            break;
        }
        if tree.is(a, Some(W), "del")?
            || tree.is(a, Some(W), "moveFrom")?
            || tree.is(a, Some(W), "txbxContent")?
            || tree.is(a, Some(MC), "Fallback")?
        {
            return Ok(true);
        }
        cur = tree.parent(a)?;
    }
    Ok(false)
}

/// Finds the enclosing story container (`w:body`, `w:txbxContent`, or root) for `node`.
fn story_scope(tree: &Tree, node: NodeId) -> Result<NodeId, Error> {
    let mut cur = tree.parent(node)?;
    while let Some(a) = cur {
        if tree.is(a, Some(W), "body")? || tree.is(a, Some(W), "txbxContent")? {
            return Ok(a);
        }
        cur = tree.parent(a)?;
    }
    Ok(tree.root_element())
}

/// Checks structural boundaries on a block before replacing or deleting it:
/// no section break (on the block or any descendant), no cutting through an
/// open multi-paragraph field.
fn check_block_boundaries(tree: &Tree, node: NodeId) -> Result<(), Error> {
    if tree.is(node, Some(W), "sectPr")? {
        return Err(Error::Invalid(
            "the block is a section break; editing it would remove the section break".into(),
        ));
    }
    for d in tree.descendants(node)? {
        if tree.is(d, Some(W), "sectPr")? {
            return Err(Error::Invalid(
                "the block contains a section break; editing it would remove the section break"
                    .into(),
            ));
        }
    }
    // Seed complex field depth from the containing story so a middle paragraph
    // of a multi-paragraph field (with no fldChar of its own) is caught too.
    let scope = story_scope(tree, node)?;
    let mut entry_depth = 0i32;
    for d in tree.descendants(scope)? {
        if d == node {
            break;
        }
        if tree.is(d, Some(W), "fldChar")? && !fld_char_excluded(tree, scope, d)? {
            match tree.attribute(d, Some(W), "fldCharType")?.as_deref() {
                Some("begin") => entry_depth += 1,
                Some("end") => entry_depth = (entry_depth - 1).max(0),
                _ => {}
            }
        }
    }
    if entry_depth > 0 {
        return Err(Error::Invalid(
            "cannot cut through a field that began in an earlier block".into(),
        ));
    }
    // Check if the block itself contains an unmatched fldChar begin/end.
    let mut depth = 0i32;
    for d in tree.descendants(node)? {
        if tree.is(d, Some(W), "fldChar")? && !fld_char_excluded(tree, node, d)? {
            match tree.attribute(d, Some(W), "fldCharType")?.as_deref() {
                Some("begin") => depth += 1,
                Some("end") => {
                    depth -= 1;
                    if depth < 0 {
                        return Err(Error::Invalid(
                            "cannot cut through a field that began in an earlier block".into(),
                        ));
                    }
                }
                _ => {}
            }
        }
    }
    if depth > 0 {
        return Err(Error::Invalid(
            "cannot cut through a field that continues into a later block".into(),
        ));
    }
    Ok(())
}

/// Locates a block using pack kind rules (`heading`, `fill`) when a pack is present.
fn locate_block<'a>(
    views: &'a Views,
    loc: &Locator,
    pack: Option<&Pack>,
) -> Result<&'a Block, Error> {
    match pack {
        Some(p) => p.locate(views, loc),
        None => views.locate(loc),
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_replace(
    doc: &mut Document,
    target: &JsonLocator,
    content_spec: &ContentSpec,
    pack: Option<&Pack>,
    track: Option<&Track>,
    allow_protected: bool,
    protected_prefixes: &[String],
    base_dir: Option<&Path>,
    typst: &dyn TypstEvaluator,
) -> Result<usize, Error> {
    let loc = target.to_locator()?;
    let node = locate_block(doc.views()?, &loc, pack)?.node;
    check_pack_kind_protection(doc, node, pack, allow_protected)?;
    let main = doc.main_part().to_string();
    {
        let tree = doc.xml(&main)?;
        protect::check_node_edit(tree, node, protected_prefixes, allow_protected)?;
        check_block_boundaries(tree, node)?;
        check_foreign_revisions(tree, node, track)?;
    }
    let (content, files) = load_content(content_spec, base_dir, typst)?;
    let write_opts = build_write_options(
        doc,
        &content,
        files,
        pack,
        track,
        allow_protected,
        protected_prefixes,
    )?;
    let inserted = doc.insert(Place::Replace(node), &content.blocks, &write_opts)?;
    Ok(inserted.nodes.iter().map(Vec::len).sum())
}

#[allow(clippy::too_many_arguments)]
fn exec_insert(
    doc: &mut Document,
    before: Option<&JsonLocator>,
    after: Option<&JsonLocator>,
    at: Option<&JsonLocator>,
    end: bool,
    content_spec: &ContentSpec,
    pack: Option<&Pack>,
    track: Option<&Track>,
    allow_protected: bool,
    protected_prefixes: &[String],
    base_dir: Option<&Path>,
    typst: &dyn TypstEvaluator,
) -> Result<usize, Error> {
    let pos_count = usize::from(before.is_some())
        + usize::from(after.is_some())
        + usize::from(at.is_some())
        + usize::from(end);
    if pos_count > 1 {
        return Err(Error::Invalid(
            "insert accepts at most one of: before, after, at, end".into(),
        ));
    }
    let place = if let Some(b) = before {
        let loc = b.to_locator()?;
        let node = locate_block(doc.views()?, &loc, pack)?.node;
        Place::Before(node)
    } else if let Some(a) = after {
        let loc = a.to_locator()?;
        let node = locate_block(doc.views()?, &loc, pack)?.node;
        Place::After(node)
    } else if let Some(p) = at {
        let loc = p.to_locator()?;
        let node = locate_block(doc.views()?, &loc, pack)?.node;
        check_pack_kind_protection(doc, node, pack, allow_protected)?;
        let main = doc.main_part().to_string();
        {
            let tree = doc.xml(&main)?;
            protect::check_node_edit(tree, node, protected_prefixes, allow_protected)?;
            check_block_boundaries(tree, node)?;
            check_foreign_revisions(tree, node, track)?;
        }
        Place::Replace(node)
    } else {
        Place::End
    };
    let (content, files) = load_content(content_spec, base_dir, typst)?;
    let write_opts = build_write_options(
        doc,
        &content,
        files,
        pack,
        track,
        allow_protected,
        protected_prefixes,
    )?;
    let inserted = doc.insert(place, &content.blocks, &write_opts)?;
    Ok(inserted.nodes.iter().map(Vec::len).sum())
}

fn exec_delete(
    doc: &mut Document,
    target: &JsonLocator,
    pack: Option<&Pack>,
    track: Option<&Track>,
    allow_protected: bool,
    protected_prefixes: &[String],
) -> Result<usize, Error> {
    let loc = target.to_locator()?;
    let node = locate_block(doc.views()?, &loc, pack)?.node;
    check_pack_kind_protection(doc, node, pack, allow_protected)?;
    let main = doc.main_part().to_string();
    {
        let tree = doc.xml(&main)?;
        protect::check_node_edit(tree, node, protected_prefixes, allow_protected)?;
        check_block_boundaries(tree, node)?;
        check_foreign_revisions(tree, node, track)?;
    }
    let opts = WriteOptions {
        track: track.cloned(),
        allow_protected,
        protected_prefixes: protected_prefixes.to_vec(),
        ..WriteOptions::default()
    };
    doc.insert(Place::Replace(node), &[], &opts)?;
    Ok(1)
}

#[allow(clippy::too_many_arguments)]
fn exec_replace_text(
    doc: &mut Document,
    target: Option<&JsonLocator>,
    find: &str,
    with: &str,
    pack: Option<&Pack>,
    track: Option<&Track>,
    allow_protected: bool,
    protected_prefixes: &[String],
) -> Result<usize, Error> {
    let paras: Vec<NodeId> = if let Some(target) = target {
        let loc = target.to_locator()?;
        let (block_id, block_node) = {
            let views = doc.views()?;
            let block = locate_block(views, &loc, pack)?;
            (block.id, block.node)
        };
        check_pack_kind_protection(doc, block_node, pack, allow_protected)?;
        let views = doc.views()?;
        views
            .paragraphs()
            .iter()
            .filter(|p| p.location.story == StoryKind::Main && p.location.block == Some(block_id))
            .map(|p| p.node)
            .collect()
    } else {
        let views = doc.views()?;
        let styles = views.styles();
        // If pack has protected kinds and !allow_protected, remember their block ids.
        let mut protected_blocks: HashSet<BlockId> = HashSet::new();
        if !allow_protected && let Some(pack) = pack {
            for block in views.blocks() {
                if pack.protected_kind_for(block, styles)?.is_some() {
                    protected_blocks.insert(block.id);
                }
            }
        }
        views
            .paragraphs()
            .iter()
            .filter(|p| p.location.story != StoryKind::Comment)
            .map(|p| {
                if p.location.story == StoryKind::Main
                    && let Some(bid) = p.location.block
                    && protected_blocks.contains(&bid)
                    && p.text.contains(find)
                {
                    return Err(Error::Protected {
                        tag: format!("block:{bid}"),
                    });
                }
                Ok(p.node)
            })
            .collect::<Result<Vec<_>, Error>>()?
    };
    let replace_opts = ReplaceOptions {
        allow_protected,
        protected_prefixes: protected_prefixes.to_vec(),
    };
    let report = revise::replace_all_with_options(doc, &paras, find, with, track, &replace_opts)?;
    if let Some((_, err)) = report.refused.into_iter().next() {
        return Err(err);
    }
    Ok(report.replaced.into_iter().map(|(_, n)| n).sum())
}

/// Grid cell entry built by walking `w:tr` / `w:tc` of a `w:tbl`.
#[derive(Debug, Clone)]
enum GridSlot {
    /// Origin cell at `(row, col)`.
    Cell(NodeId),
    /// Continuation of a horizontal or vertical merge.
    Merged,
}

fn table_grid(tree: &Tree, tbl: NodeId) -> Result<Vec<Vec<GridSlot>>, Error> {
    let mut grid: Vec<Vec<GridSlot>> = Vec::new();
    for tr in tree.elements(tbl)? {
        if !tree.is(tr, Some(W), "tr")? {
            continue;
        }
        let mut row: Vec<GridSlot> = Vec::new();
        for tc in tree.elements(tr)? {
            if !tree.is(tc, Some(W), "tc")? {
                continue;
            }
            let tc_pr = tree.child(tc, Some(W), "tcPr")?;
            let span: usize = match tc_pr {
                Some(pr) => match tree.child(pr, Some(W), "gridSpan")? {
                    Some(gs) => tree
                        .attribute(gs, Some(W), "val")?
                        .and_then(|v| v.parse::<usize>().ok())
                        .unwrap_or(1)
                        .max(1),
                    None => 1,
                },
                None => 1,
            };
            let is_vmerge_cont = match tc_pr {
                Some(pr) => match tree.child(pr, Some(W), "vMerge")? {
                    Some(vm) => tree.attribute(vm, Some(W), "val")?.as_deref() != Some("restart"),
                    None => false,
                },
                None => false,
            };
            if is_vmerge_cont {
                for _ in 0..span {
                    row.push(GridSlot::Merged);
                }
            } else {
                row.push(GridSlot::Cell(tc));
                for _ in 1..span {
                    row.push(GridSlot::Merged);
                }
            }
        }
        grid.push(row);
    }
    Ok(grid)
}

#[allow(clippy::too_many_arguments)]
fn exec_set_cells(
    doc: &mut Document,
    target: &JsonLocator,
    table: &CellTable,
    pack: Option<&Pack>,
    track: Option<&Track>,
    allow_protected: bool,
    protected_prefixes: &[String],
) -> Result<(usize, Vec<SkippedCell>), Error> {
    let loc = target.to_locator()?;
    let tbl_node = {
        let views = doc.views()?;
        let block = locate_block(views, &loc, pack)?;
        if block.kind != BlockKind::Table {
            return Err(Error::Invalid(format!("target {loc} is not a table")));
        }
        block.node
    };
    check_pack_kind_protection(doc, tbl_node, pack, allow_protected)?;
    let main = doc.main_part().to_string();
    {
        let tree = doc.xml(&main)?;
        // Check if the table itself is wrapped inside a protected content control.
        if !allow_protected
            && let Some(tag) = protect::protected_ancestor(tree, tbl_node, protected_prefixes)?
        {
            return Err(Error::Protected { tag });
        }
    }
    let grid = {
        let tree = doc.xml(&main)?;
        table_grid(tree, tbl_node)?
    };
    let replace_opts = ReplaceOptions {
        allow_protected,
        protected_prefixes: protected_prefixes.to_vec(),
    };
    let mut changed = 0usize;
    let mut skipped = Vec::new();
    for (dr, row_vals) in table.rows.iter().enumerate() {
        let r = table.start_row + dr;
        for (dc, new_text) in row_vals.iter().enumerate() {
            let c = table.start_col + dc;
            let Some(grid_row) = grid.get(r) else {
                skipped.push(SkippedCell {
                    row: r,
                    col: c,
                    reason: "row out of table bounds".into(),
                });
                continue;
            };
            let Some(slot) = grid_row.get(c) else {
                skipped.push(SkippedCell {
                    row: r,
                    col: c,
                    reason: "column out of table bounds".into(),
                });
                continue;
            };
            let tc = match slot {
                GridSlot::Merged => {
                    skipped.push(SkippedCell {
                        row: r,
                        col: c,
                        reason: "merged cell".into(),
                    });
                    continue;
                }
                GridSlot::Cell(tc) => *tc,
            };
            // Inspect cell structure.
            let (paras, has_nested_tbl, protected_tag) = {
                let tree = doc.xml(&main)?;
                let mut paras = Vec::new();
                let mut nested = false;
                for child in tree.elements(tc)? {
                    if tree.is(child, Some(W), "p")? {
                        paras.push(child);
                    } else if tree.is(child, Some(W), "tbl")? {
                        nested = true;
                    }
                }
                let prot = if !allow_protected {
                    protect::protected_in_subtree(tree, tc, protected_prefixes)?
                } else {
                    None
                };
                (paras, nested, prot)
            };
            if let Some(tag) = protected_tag {
                skipped.push(SkippedCell {
                    row: r,
                    col: c,
                    reason: format!("protected content control ({tag})"),
                });
                continue;
            }
            if has_nested_tbl {
                skipped.push(SkippedCell {
                    row: r,
                    col: c,
                    reason: "contains nested table".into(),
                });
                continue;
            }
            if paras.len() != 1 {
                skipped.push(SkippedCell {
                    row: r,
                    col: c,
                    reason: format!("cell has {} paragraphs", paras.len()),
                });
                continue;
            }
            let para = paras[0];
            // Read current visible text of the cell paragraph.
            let current_text = {
                let views = doc.views()?;
                views
                    .paragraphs()
                    .iter()
                    .find(|p| p.node == para)
                    .map(|p| p.text.clone())
                    .unwrap_or_default()
            };
            if current_text == *new_text {
                // Leave unchanged cell bytes completely untouched!
                continue;
            }
            if current_text.is_empty() {
                // Insert text into an empty cell paragraph.
                insert_text_into_empty_para(doc, &main, para, new_text, track)?;
                changed += 1;
            } else {
                match revise::replace_in_paragraph_with_options(
                    doc,
                    para,
                    &current_text,
                    new_text,
                    track,
                    &replace_opts,
                ) {
                    Ok(n) if n > 0 => changed += 1,
                    Ok(_) => {}
                    Err(e @ Error::ForeignRevision { .. }) => return Err(e),
                    Err(e) => {
                        skipped.push(SkippedCell {
                            row: r,
                            col: c,
                            reason: e.to_string(),
                        });
                    }
                }
            }
        }
    }
    Ok((changed, skipped))
}

/// Appends a single run (or tracked `<w:ins>`) with `text` into an empty paragraph.
fn insert_text_into_empty_para(
    doc: &mut Document,
    part: &str,
    para: NodeId,
    text: &str,
    track: Option<&Track>,
) -> Result<(), Error> {
    if text.is_empty() {
        return Ok(());
    }
    let escaped = escape_xml_text(text);
    let space = if text.starts_with(' ') || text.ends_with(' ') {
        " xml:space=\"preserve\""
    } else {
        ""
    };
    let xml = if let Some(rev) = track {
        let rev_id = next_revision_id(doc, part)?;
        format!(
            "<w:ins w:id=\"{rev_id}\" w:author=\"{}\" w:date=\"{}\"><w:r><w:t{space}>{escaped}</w:t></w:r></w:ins>",
            escape_xml_attr(&rev.author),
            escape_xml_attr(&rev.date)
        )
    } else {
        format!("<w:r><w:t{space}>{escaped}</w:t></w:r>")
    };
    let tree = doc.xml(part)?;
    let nodes = tree.parse_fragment(&xml, crate::content::RAW_PREFIXES)?;
    for n in nodes {
        tree.append(para, n)?;
    }
    Ok(())
}

fn next_revision_id(doc: &mut Document, part: &str) -> Result<u64, Error> {
    let tree = doc.xml(part)?;
    let mut max_id = 0u64;
    for n in tree.descendants(tree.root_element())? {
        if let Some(val) = tree.attribute(n, Some(W), "id")?
            && let Ok(id) = val.trim().parse::<u64>()
        {
            max_id = max_id.max(id);
        }
    }
    Ok(max_id.saturating_add(1))
}

fn escape_xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

fn escape_xml_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn exec_set_caption(
    doc: &mut Document,
    target: &JsonLocator,
    new_caption: &str,
    pack: Option<&Pack>,
    track: Option<&Track>,
    allow_protected: bool,
    protected_prefixes: &[String],
) -> Result<usize, Error> {
    let loc = target.to_locator()?;
    let caption_para = {
        let views = doc.views()?;
        let blocks = views.blocks();
        let fields = views.fields();
        let has_seq = |bid: BlockId| {
            fields
                .iter()
                .any(|f| f.kind == "SEQ" && f.location.block == Some(bid))
        };
        if let Some(label_name) = &target.label {
            let span = views.labelled(label_name)?;
            span.iter()
                .copied()
                .find(|b| b.kind == BlockKind::Paragraph && has_seq(b.id))
                .or_else(|| {
                    span.iter()
                        .copied()
                        .find(|b| b.kind == BlockKind::Paragraph)
                })
                .map(|b| b.node)
                .ok_or_else(|| {
                    Error::Invalid(format!(
                        "no caption paragraph found for label {label_name:?}"
                    ))
                })?
        } else {
            let block = locate_block(views, &loc, pack)?;
            if block.kind == BlockKind::Paragraph && has_seq(block.id) {
                block.node
            } else if block.kind == BlockKind::Table {
                // Table caption is usually immediately before the table (or after).
                let prev = block.index.checked_sub(1).and_then(|i| blocks.get(i));
                let next = blocks.get(block.index + 1);
                prev.filter(|b| b.kind == BlockKind::Paragraph && has_seq(b.id))
                    .or_else(|| next.filter(|b| b.kind == BlockKind::Paragraph && has_seq(b.id)))
                    .map(|b| b.node)
                    .ok_or_else(|| {
                        Error::Invalid(format!("no caption paragraph found for table {loc}"))
                    })?
            } else {
                // Figure caption is usually immediately after the figure paragraph (or before).
                let next = blocks.get(block.index + 1);
                let prev = block.index.checked_sub(1).and_then(|i| blocks.get(i));
                next.filter(|b| b.kind == BlockKind::Paragraph && has_seq(b.id))
                    .or_else(|| prev.filter(|b| b.kind == BlockKind::Paragraph && has_seq(b.id)))
                    .map(|b| b.node)
                    .ok_or_else(|| {
                        Error::Invalid(format!("no caption paragraph found for {loc}"))
                    })?
            }
        }
    };

    check_pack_kind_protection(doc, caption_para, pack, allow_protected)?;
    let main = doc.main_part().to_string();
    {
        let tree = doc.xml(&main)?;
        protect::check_node_edit(tree, caption_para, protected_prefixes, allow_protected)?;
    }

    // Extract the caption text after the last SEQ field, or after the caption
    // separator when the caption paragraph has no SEQ field.
    let separator = pack
        .map(|p| p.captions().separator)
        .unwrap_or_else(|| ": ".to_string());
    let (seen_field, after_seq) = {
        let tree = doc.xml(&main)?;
        text_after_last_field(tree, caption_para)?
    };
    let (has_sep, old_text) = if seen_field {
        let stripped = strip_caption_separator(&after_seq, &separator);
        (!after_seq.is_empty(), stripped)
    } else {
        split_plain_caption_text(&after_seq, &separator)
    };
    if old_text == new_caption {
        return Ok(0);
    }
    let replace_opts = ReplaceOptions {
        allow_protected,
        protected_prefixes: protected_prefixes.to_vec(),
    };
    if !old_text.is_empty() {
        revise::replace_after_last_field_in_paragraph_with_options(
            doc,
            caption_para,
            old_text,
            new_caption,
            track,
            &replace_opts,
        )?;
    } else {
        let full = if has_sep || after_seq.is_empty() && !seen_field {
            new_caption.to_string()
        } else {
            format!("{separator}{new_caption}")
        };
        insert_text_into_empty_para(doc, &main, caption_para, &full, track)?;
    }
    Ok(1)
}

/// Collects visible text in `para` that appears after the last field (`fldChar end` or `fldSimple`),
/// or the full paragraph text when `para` contains no field.
fn text_after_last_field(tree: &Tree, para: NodeId) -> Result<(bool, String), Error> {
    let mut after = String::new();
    let mut full = String::new();
    let mut field_depth = 0i32;
    let mut seen_field = false;
    for node in tree.descendants(para)? {
        if tree.is(node, Some(W), "fldChar")? {
            match tree.attribute(node, Some(W), "fldCharType")?.as_deref() {
                Some("begin") => {
                    field_depth += 1;
                    seen_field = true;
                }
                Some("end") => {
                    field_depth = (field_depth - 1).max(0);
                    after.clear();
                }
                _ => {}
            }
            continue;
        }
        if tree.is(node, Some(W), "fldSimple")? {
            seen_field = true;
            after.clear();
            continue;
        }
        if field_depth == 0 && tree.is(node, Some(W), "t")? {
            // Skip text inside fldSimple or deleted revisions.
            let mut skip = false;
            let mut cur = tree.parent(node)?;
            while let Some(a) = cur {
                if a == para {
                    break;
                }
                if tree.is(a, Some(W), "fldSimple")?
                    || tree.is(a, Some(W), "del")?
                    || tree.is(a, Some(W), "moveFrom")?
                {
                    skip = true;
                    break;
                }
                cur = tree.parent(a)?;
            }
            if !skip {
                let txt = tree.text_content(node)?;
                full.push_str(&txt);
                if seen_field {
                    after.push_str(&txt);
                }
            }
        }
    }
    Ok(if seen_field {
        (true, after)
    } else {
        (false, full)
    })
}

fn split_plain_caption_text<'a>(full: &'a str, sep: &str) -> (bool, &'a str) {
    if !sep.is_empty()
        && let Some((_, rest)) = full.split_once(sep)
    {
        return (true, rest);
    }
    for candidate in [": ", ". ", " — ", " – ", " - ", ":"] {
        if let Some((_, rest)) = full.split_once(candidate) {
            return (true, rest.trim_start());
        }
    }
    (false, full.trim())
}

fn strip_caption_separator<'a>(after_seq: &'a str, sep: &str) -> &'a str {
    if let Some(rest) = after_seq.strip_prefix(sep) {
        return rest;
    }
    for candidate in [": ", ": ", ". ", " — ", " – ", " - ", ":", "."] {
        if let Some(rest) = after_seq.strip_prefix(candidate) {
            return rest.trim_start();
        }
    }
    after_seq.trim_start()
}

fn exec_replace_image(
    doc: &mut Document,
    target: &JsonLocator,
    file: &Path,
    pack: Option<&Pack>,
    allow_protected: bool,
    protected_prefixes: &[String],
    base_dir: Option<&Path>,
) -> Result<usize, Error> {
    let loc = target.to_locator()?;
    let (para_node, img_index) = {
        let views = doc.views()?;
        let block = locate_block(views, &loc, pack)?;
        let img = block.content.iter().find_map(|inl| match inl {
            Inline::Drawing { image, .. } => *image,
            _ => None,
        });
        let Some(idx) = img else {
            return Err(Error::Invalid(format!(
                "no embedded picture found at {loc}"
            )));
        };
        (block.node, idx)
    };
    check_pack_kind_protection(doc, para_node, pack, allow_protected)?;
    let main = doc.main_part().to_string();
    {
        let tree = doc.xml(&main)?;
        protect::check_node_edit(tree, para_node, protected_prefixes, allow_protected)?;
    }
    let (part, shared) = {
        let views = doc.views()?;
        let part = views
            .images()
            .get(img_index)
            .and_then(|im| im.part.clone())
            .ok_or_else(|| Error::Invalid(format!("picture at {loc} is linked, not embedded")))?;
        let shared = views
            .images()
            .iter()
            .filter(|im| im.part.as_deref() == Some(&part))
            .count();
        (part, shared)
    };
    if shared > 1 {
        return Err(Error::Invalid(format!(
            "{part} is shared by {shared} pictures; replacing it would change them all"
        )));
    }
    let path = resolve_path(base_dir, file);
    let bytes = std::fs::read(&path).map_err(|source| Error::Io {
        action: "read",
        path,
        source,
    })?;
    doc.replace_image_with_options(
        &part,
        bytes,
        &ProtectionOptions {
            allow_protected,
            protected_prefixes: protected_prefixes.to_vec(),
        },
    )?;
    Ok(1)
}

/// Report returned by [`fill_fields`].
#[derive(Debug, Clone, Default, Serialize)]
pub struct FillFieldsReport {
    /// Total number of placeholder occurrences replaced.
    pub replaced: usize,
    /// Check findings if checks were run.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<CheckFinding>,
}

/// Fills key/value placeholder fields in `doc` using pack `[fields]` rules
/// (or default `{{key}}` placeholders across body, headers, and footers).
pub fn fill_fields(
    doc: &mut Document,
    values: &[(String, String)],
    pack: Option<&Pack>,
    track: Option<&Track>,
    allow_protected: bool,
) -> Result<usize, Error> {
    let protected_prefixes: Vec<String> =
        pack.map(|p| p.protect.prefixes.clone()).unwrap_or_default();
    let replace_opts = ReplaceOptions {
        allow_protected,
        protected_prefixes,
    };
    let backup = doc.snapshot();
    let mut total = 0usize;
    for (key, value) in values {
        let res = fill_one_field(doc, key, value, pack, track, &replace_opts);
        match res {
            Ok(n) => total += n,
            Err(e) => {
                doc.restore(backup);
                return Err(e);
            }
        }
    }
    Ok(total)
}

fn fill_one_field(
    doc: &mut Document,
    key: &str,
    value: &str,
    pack: Option<&Pack>,
    track: Option<&Track>,
    replace_opts: &ReplaceOptions,
) -> Result<usize, Error> {
    let field_spec = pack.and_then(|p| p.fields.get(key));
    let parts = field_spec.map(|f| f.parts.as_slice()).unwrap_or(&[
        FieldPart::Body,
        FieldPart::Headers,
        FieldPart::Footers,
    ]);

    let (paras, protected_kind_paras): (Vec<(NodeId, String)>, HashMap<NodeId, String>) = {
        let views = doc.views()?;
        let styles = views.styles();
        let mut protected_blocks: HashMap<BlockId, String> = HashMap::new();
        if !replace_opts.allow_protected
            && let Some(pack) = pack
        {
            for block in views.blocks() {
                if let Some(kind_name) = pack.protected_kind_for(block, styles)? {
                    protected_blocks.insert(block.id, kind_name);
                }
            }
        }
        let first_heading_idx = views
            .blocks()
            .iter()
            .find(|b| b.level.is_some())
            .map(|b| b.index);
        let cover_blocks: HashSet<BlockId> = if parts.contains(&FieldPart::Cover) {
            views
                .blocks()
                .iter()
                .filter(|b| first_heading_idx.is_none_or(|h| b.index < h))
                .map(|b| b.id)
                .collect()
        } else {
            HashSet::new()
        };
        let mut paras = Vec::new();
        let mut prot_paras = HashMap::new();
        for p in views.paragraphs() {
            let keep = match p.location.story {
                StoryKind::Main => {
                    parts.contains(&FieldPart::Body)
                        || (parts.contains(&FieldPart::Cover)
                            && p.location
                                .block
                                .is_some_and(|bid| cover_blocks.contains(&bid)))
                }
                StoryKind::TextBox => parts.contains(&FieldPart::Body),
                StoryKind::Header => parts.contains(&FieldPart::Headers),
                StoryKind::Footer => parts.contains(&FieldPart::Footers),
                StoryKind::Footnote | StoryKind::Endnote | StoryKind::Comment => false,
            };
            if keep {
                if p.location.story == StoryKind::Main
                    && let Some(bid) = p.location.block
                    && let Some(kind_name) = protected_blocks.get(&bid)
                {
                    prot_paras.insert(p.node, kind_name.clone());
                }
                paras.push((p.node, p.text.clone()));
            }
        }
        (paras, prot_paras)
    };
    let para_nodes: Vec<NodeId> = paras.iter().map(|(n, _)| *n).collect();

    if let Some(spec) = field_spec {
        let mut count = 0usize;
        if let Some(lit) = &spec.placeholder {
            for (node, text) in &paras {
                if text.contains(lit.as_str())
                    && let Some(kind_name) = protected_kind_paras.get(node)
                {
                    return Err(Error::Protected {
                        tag: format!("kind:{kind_name}"),
                    });
                }
            }
            let report = revise::replace_all_with_options(
                doc,
                &para_nodes,
                lit,
                value,
                track,
                replace_opts,
            )?;
            if let Some((_, err)) = report.refused.into_iter().next() {
                return Err(err);
            }
            count += report.replaced.into_iter().map(|(_, n)| n).sum::<usize>();
        }
        if let Some(pat) = &spec.pattern {
            let re = Regex::new(pat).map_err(|e| {
                Error::Invalid(format!("pack field {key:?} invalid pattern {pat:?}: {e}"))
            })?;
            for (node, text) in &paras {
                if re.find(text).is_some_and(|m| !m.as_str().is_empty())
                    && let Some(kind_name) = protected_kind_paras.get(node)
                {
                    return Err(Error::Protected {
                        tag: format!("kind:{kind_name}"),
                    });
                }
            }
            let report = revise::replace_all_regex_with_options(
                doc,
                &para_nodes,
                &re,
                value,
                track,
                replace_opts,
            )?;
            if let Some((_, err)) = report.refused.into_iter().next() {
                return Err(err);
            }
            count += report.replaced.into_iter().map(|(_, n)| n).sum::<usize>();
        }
        Ok(count)
    } else {
        let lit = format!("{{{{{key}}}}}");
        for (node, text) in &paras {
            if text.contains(lit.as_str())
                && let Some(kind_name) = protected_kind_paras.get(node)
            {
                return Err(Error::Protected {
                    tag: format!("kind:{kind_name}"),
                });
            }
        }
        let report =
            revise::replace_all_with_options(doc, &para_nodes, &lit, value, track, replace_opts)?;
        if let Some((_, err)) = report.refused.into_iter().next() {
            return Err(err);
        }
        Ok(report.replaced.into_iter().map(|(_, n)| n).sum())
    }
}
