//! The R interface to the engine, through extendr.
//!
//! Every entry point returns a list: `list(ok = value)` on success, or
//! `list(error = kind, message = text)` when the engine, the Typst mapping
//! or the call refuses. The R side turns the second form into a condition
//! of class `tabellion_error_<kind>`. A panic is caught at the same seam and
//! reported as kind `internal`, so no failure ends the R session.
//!
//! Content crosses the seam in the content model's JSON form, except for
//! the cells of a data frame, which come as character vectors so that a
//! large table costs no JSON. What the views return goes back in their
//! JSON shapes, which the R side reads with jsonlite.

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;

use extendr_api::prelude::*;

use extendr_ffi::{R_ExternalPtrProtected, R_ExternalPtrTag, R_SetExternalPtrProtected};
use nebu_docx::content::{Align, Block, Cell, Inline, Row, Table, TableStyleDef};
use nebu_docx::{
    Content, Document, EditSession, Locator, Place, Revisions, TextOptions, Track, WriteOptions,
};

// Counts what the Rust code holds, so a child R process can bound a Typst
// evaluation; without a limit it only counts.
#[global_allocator]
static ALLOC: tabellion_typst::memory::Counting = tabellion_typst::memory::Counting;

/// A refusal: its kind, which names the R condition class, and the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fail {
    /// `invalid`, `typst`, `typst_unsupported`, `style`, `io`, `not_docx`,
    /// `unsupported`, `limit`, `xml`, `foreign_revision`, `package` or
    /// `internal`.
    pub kind: &'static str,
    /// What is wrong.
    pub message: String,
}

impl Fail {
    fn invalid(message: impl Into<String>) -> Fail {
        Fail {
            kind: "invalid",
            message: message.into(),
        }
    }
}

impl From<nebu_docx::Error> for Fail {
    fn from(e: nebu_docx::Error) -> Fail {
        use nebu_docx::Error as E;
        let kind = match &e {
            E::Io { .. } => "io",
            E::Zip(_) | E::NotWord(_) => "not_docx",
            E::MissingPart(_) | E::PartExists(_) | E::PartName { .. } => "package",
            E::Limit { .. } => "limit",
            E::Xml { .. } => "xml",
            E::Unsupported(_) => "unsupported",
            E::Invalid(_) | E::Edit(_) => "invalid",
            E::ForeignRevision { .. } => "foreign_revision",
            _ => "internal",
        };
        Fail {
            kind,
            message: e.to_string(),
        }
    }
}

impl From<tabellion_typst::Error> for Fail {
    fn from(e: tabellion_typst::Error) -> Fail {
        use tabellion_typst::Error as E;
        let kind = match &e {
            E::Io { .. } => "io",
            E::Typst { .. } => "typst",
            E::Unsupported { .. } => "typst_unsupported",
            E::Style(_) => "style",
            E::Limit { .. } => "limit",
        };
        Fail {
            kind,
            message: e.to_string(),
        }
    }
}

impl From<extendr_api::Error> for Fail {
    fn from(e: extendr_api::Error) -> Fail {
        Fail::invalid(format!("{e:?}"))
    }
}

/// A fallible result. extendr brings a one-argument `Result` into scope, so
/// the standard form goes by name.
pub type Fallible<T> = std::result::Result<T, Fail>;

/// Runs an entry point and reports its outcome as a list; a panic becomes
/// an `internal` refusal.
fn guard(f: impl FnOnce() -> Fallible<Robj>) -> Robj {
    let outcome = catch_unwind(AssertUnwindSafe(f));
    let (kind, message) = match outcome {
        Ok(Ok(value)) => return list!(ok = value).into(),
        Ok(Err(fail)) => (fail.kind, fail.message),
        Err(panic) => {
            let what = panic
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "no message".to_string());
            (
                "internal",
                format!(
                    "internal error in the engine ({what}); the document is unchanged where the call failed, please report this"
                ),
            )
        }
    };
    list!(error = kind, message = message).into()
}

/// A document edit session shared with R, behind one handle.
pub type DocHandle = ExternalPtr<RefCell<Option<EditSession>>>;

/// Marks the `prot` slot of every handle this package makes, so that a
/// foreign external pointer is refused before its address is touched.
const HANDLE_MARKER: &str = "tabellion-document-handle-v1";

fn checked_handle(obj: &Robj) -> Fallible<DocHandle> {
    if !obj.is_external_pointer() {
        return Err(Fail::invalid("a document handle is an external pointer"));
    }
    let tag_ok = single_threaded(|| unsafe {
        Robj::from_sexp(R_ExternalPtrTag(obj.get())).as_str()
            == Some(std::any::type_name::<RefCell<Option<EditSession>>>())
    });
    let prot_ok = single_threaded(|| unsafe {
        Robj::from_sexp(R_ExternalPtrProtected(obj.get())).as_str() == Some(HANDLE_MARKER)
    });
    if !(tag_ok && prot_ok) {
        return Err(Fail::invalid("not a document handle from this package"));
    }
    // A handle saved with the workspace or with saveRDS() comes back with
    // its tag and marker but without the document, which lived only in
    // the session that opened it.
    // SAFETY: the address is only compared with null, not read.
    if single_threaded(|| unsafe { obj.external_ptr_addr::<std::ffi::c_void>().is_null() }) {
        return Err(Fail {
            kind: "closed",
            message: "this document handle holds no document: it was restored from a saved \
                      workspace or file, and a document lives only in the R session that opened \
                      it; open the .docx file again"
                .into(),
        });
    }
    Ok(DocHandle::try_from(obj)?)
}

/// Runs `f` on the edit session behind a handle.
fn with_session<T>(doc: &Robj, f: impl FnOnce(&mut EditSession) -> Fallible<T>) -> Fallible<T> {
    let handle = checked_handle(doc)?;
    let mut d = handle
        .try_borrow_mut()
        .map_err(|_| Fail::invalid("the document is in use by another call"))?;
    match d.as_mut() {
        Some(d) => f(d),
        None => Err(Fail {
            kind: "closed",
            message: "the document was closed with close_docx(); open the .docx file again".into(),
        }),
    }
}

/// Runs `f` on the underlying [`Document`] after flushing pending fields and
/// invalidating the edit session's cached indices.
fn with_doc<T>(doc: &Robj, f: impl FnOnce(&mut Document) -> Fallible<T>) -> Fallible<T> {
    with_session(doc, |s| f(s.document_mut()?))
}

fn json<T: serde::Serialize>(value: &T) -> Fallible<Robj> {
    serde_json::to_string(value)
        .map(Robj::from)
        .map_err(|e| Fail {
            kind: "internal",
            message: e.to_string(),
        })
}

/// A track record from an author and a date in Word's form.
fn track(author: Option<&str>, date: Option<&str>) -> Fallible<Option<Track>> {
    let Some(author) = author else {
        return Ok(None);
    };
    if author.trim().is_empty() {
        return Err(Fail::invalid("a tracked change needs an author's name"));
    }
    Ok(Some(match date {
        Some(date) => {
            let ok = date.len() == 20
                && date.as_bytes()[4] == b'-'
                && date.as_bytes()[10] == b'T'
                && date.ends_with('Z');
            if !ok {
                return Err(Fail::invalid(format!(
                    "{date:?} is not a date in Word's form, YYYY-MM-DDTHH:MM:SSZ"
                )));
            }
            Track {
                author: author.to_string(),
                date: date.to_string(),
            }
        }
        None => Track::now(author),
    }))
}

/// The places for blocks: `position` is `end`, `before`, `after` or
/// `replace`, and `locator` names the block in the engine's form
/// (`heading:Methods`, `label:tab-sites`, `p:1A2B3C4D`). A label spans a
/// caption and what it captions: before puts the blocks before both,
/// after puts them after both, and replace replaces both.
fn places(doc: &mut EditSession, position: &str, locator: Option<&str>) -> Fallible<Vec<Place>> {
    if position == "end" {
        return Ok(vec![Place::End]);
    }
    let locator = locator.ok_or_else(|| Fail::invalid(format!("{position}() needs a place")))?;
    let l: Locator = locator.parse()?;
    let views = doc.views()?;
    let span: Vec<nebu_docx::xml::NodeId> = match locator.strip_prefix("label:") {
        Some(label) => views.labelled(label)?.iter().map(|b| b.node).collect(),
        None => vec![views.locate(&l)?.node],
    };
    Ok(match position {
        "before" => vec![Place::Before(span[0])],
        "after" => vec![Place::After(*span.last().expect("a span has a block"))],
        "replace" => span.iter().map(|n| Place::Replace(*n)).collect(),
        other => return Err(Fail::invalid(format!("{other:?} is not a position"))),
    })
}

/// Inserts blocks and reports what happened as JSON.
fn insert(
    doc: &mut EditSession,
    content: &Content,
    position: &str,
    locator: Option<&str>,
    author: Option<&str>,
    date: Option<&str>,
    files: Option<&str>,
) -> Fallible<serde_json::Value> {
    let places = places(doc, position, locator)?;
    let mut opts = WriteOptions::for_content(content, files.map(PathBuf::from));
    opts.track = track(author, date)?;
    // The blocks go at the first place; the others of a label's span are
    // replaced by nothing.
    let empty: Vec<Block> = Vec::new();
    let items: Vec<(Place, &[Block])> = places
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let blocks: &[Block] = if i == places.len() - 1 || places.len() == 1 {
                &content.blocks
            } else {
                &empty
            };
            (*p, blocks)
        })
        .collect();
    let done = doc.insert_all(&items, &opts)?;
    Ok(serde_json::json!({
        "blocks": content.blocks.len(),
        "labels": done.labels.iter().map(|(l, _)| l).collect::<Vec<_>>(),
        "styles_added": done.styles_added,
        "table_styles": done.table_styles,
        "renumbered": done.renumbered,
    }))
}

/// Opens a template or document.
#[extendr]
fn doc_open(path: &str) -> Robj {
    guard(|| {
        let doc = EditSession::open(path)?;
        let handle = ExternalPtr::new(RefCell::new(Some(doc)));
        single_threaded(|| unsafe {
            R_SetExternalPtrProtected(handle.get(), Robj::from(HANDLE_MARKER).get());
        });
        Ok(handle.into())
    })
}

/// Frees the document; the handle then refuses every call.
#[extendr]
fn doc_close(doc: Robj) -> Robj {
    guard(|| {
        let handle = checked_handle(&doc)?;
        let mut d = handle
            .try_borrow_mut()
            .map_err(|_| Fail::invalid("the document is in use by another call"))?;
        Ok(Robj::from(d.take().is_some()))
    })
}

/// Writes the document.
#[extendr]
fn doc_save(doc: Robj, path: &str) -> Robj {
    guard(|| {
        with_session(&doc, |d| Ok(d.save(path)?))?;
        Ok(Robj::from(true))
    })
}

/// Inserts content given in the content model's JSON form.
#[extendr]
fn doc_insert(
    doc: Robj,
    content: &str,
    position: &str,
    locator: Option<&str>,
    author: Option<&str>,
    date: Option<&str>,
    files: Option<&str>,
) -> Robj {
    guard(|| {
        let content = Content::from_json(content.as_bytes())?;
        json(&with_session(&doc, |d| {
            insert(d, &content, position, locator, author, date, files)
        })?)
    })
}

/// What `add_table` sends besides the cells.
#[derive(serde::Deserialize)]
struct TableSpec {
    style: Option<String>,
    style_def: Option<serde_json::Value>,
    caption: Option<serde_json::Value>,
    label: Option<String>,
    header: bool,
    first_column: bool,
    widths: Option<Vec<f64>>,
}

/// Builds a table from columns of text: a header row of the names, then
/// one row per element, each column aligned as given.
pub fn table_from_columns(
    names: &[String],
    columns: &[Vec<Option<String>>],
    aligns: &[String],
    header: bool,
) -> Fallible<Table> {
    if names.is_empty() {
        return Err(Fail::invalid("a table needs at least one column"));
    }
    if columns.len() != names.len() || aligns.len() != names.len() {
        return Err(Fail::invalid("the columns must match the column names"));
    }
    let height = columns[0].len();
    if columns.iter().any(|c| c.len() != height) {
        return Err(Fail::invalid("the columns must all have the same length"));
    }
    let align: Vec<Option<Align>> = aligns
        .iter()
        .map(|a| match a.as_str() {
            "left" => Ok(Some(Align::Left)),
            "right" => Ok(Some(Align::Right)),
            "center" => Ok(Some(Align::Center)),
            "decimal" => Ok(Some(Align::Decimal)),
            "" => Ok(None),
            other => Err(Fail::invalid(format!("{other:?} is not an alignment"))),
        })
        .collect::<Fallible<_>>()?;
    let cell = |text: &str, a: Option<Align>| {
        let mut c = Cell::new(vec![Block::Paragraph {
            style: None,
            align: None,
            content: if text.is_empty() {
                vec![]
            } else {
                vec![Inline::text(text)]
            },
        }]);
        c.align = a;
        c
    };
    let mut rows = Vec::with_capacity(height + 1);
    if header {
        rows.push(Row {
            cells: names
                .iter()
                .zip(&align)
                .map(|(n, a)| {
                    // A header over numbers aligned on the mark stands right.
                    let a = match a {
                        Some(Align::Decimal) => Some(Align::Right),
                        other => *other,
                    };
                    cell(n, a)
                })
                .collect(),
        });
    }
    for i in 0..height {
        rows.push(Row {
            cells: columns
                .iter()
                .zip(&align)
                .map(|(c, a)| cell(c[i].as_deref().unwrap_or(""), *a))
                .collect(),
        });
    }
    if rows.is_empty() {
        return Err(Fail::invalid(
            "a table without a header needs at least one row",
        ));
    }
    Ok(Table {
        rows,
        header_rows: usize::from(header),
        first_column: false,
        style: None,
        widths: None,
        caption: None,
        label: None,
    })
}

/// Inlines from their JSON form.
fn inlines(v: &serde_json::Value) -> Fallible<Vec<Inline>> {
    let wrapped = serde_json::json!([{"type": "paragraph", "content": v}]);
    let c = Content::from_json(wrapped.to_string().as_bytes())?;
    match c.blocks.into_iter().next() {
        Some(Block::Paragraph { content, .. }) => Ok(content),
        _ => Err(Fail::invalid("a caption is text")),
    }
}

/// A table style definition from its JSON form.
fn style_def(v: &serde_json::Value) -> Fallible<TableStyleDef> {
    let wrapped = serde_json::json!({"blocks": [], "table_styles": [v]});
    let mut c = Content::from_json(wrapped.to_string().as_bytes())?;
    Ok(c.table_styles.remove(0))
}

/// Inserts a data frame's columns as a table.
#[extendr]
#[allow(clippy::too_many_arguments)]
fn doc_add_table(
    doc: Robj,
    names: Vec<String>,
    columns: List,
    aligns: Vec<String>,
    spec: &str,
    position: &str,
    locator: Option<&str>,
    author: Option<&str>,
    date: Option<&str>,
) -> Robj {
    guard(|| {
        let spec: TableSpec =
            serde_json::from_str(spec).map_err(|e| Fail::invalid(e.to_string()))?;
        let mut cols = Vec::with_capacity(columns.len());
        for value in columns.values() {
            let strings = value
                .as_str_iter()
                .ok_or_else(|| Fail::invalid("table columns must be character vectors"))?;
            cols.push(
                strings
                    .map(|s| if s.is_na() { None } else { Some(s.to_string()) })
                    .collect::<Vec<_>>(),
            );
        }
        let mut table = table_from_columns(&names, &cols, &aligns, spec.header)?;
        table.first_column = spec.first_column;
        table.widths = spec.widths;
        table.label = spec.label;
        if let Some(c) = &spec.caption {
            table.caption = Some(inlines(c)?);
        }
        let mut content = Content::default();
        if let Some(def) = &spec.style_def {
            let def = style_def(def)?;
            table.style = Some(def.name.clone());
            content.table_styles.push(def);
        } else {
            table.style = spec.style;
        }
        content.blocks.push(Block::Table(table));
        json(&with_session(&doc, |d| {
            insert(d, &content, position, locator, author, date, None)
        })?)
    })
}

fn typst_input(
    source: &str,
    file: Option<&str>,
    root: Option<&str>,
) -> Fallible<tabellion_typst::Input> {
    Ok(match (file, root) {
        (Some(file), _) => tabellion_typst::Input::file(file)?,
        (None, Some(root)) => tabellion_typst::Input::text_in(source, root),
        (None, None) => tabellion_typst::Input::text(source),
    })
}

/// Typst source as content: `list(ok = json)` with the content model's
/// JSON form and the warnings. With `max_memory_mb`, this process may hold
/// that much more heap from now on, and stops when it would hold more:
/// only a child R process that `add_typst(max_memory =)` started for this
/// one conversion passes it.
#[extendr]
fn typst_convert(
    source: &str,
    file: Option<&str>,
    root: Option<&str>,
    max_memory_mb: Option<f64>,
) -> Robj {
    guard(|| {
        if let Some(mb) = max_memory_mb {
            tabellion_typst::memory::limit_more((mb.max(0.0) * 1048576.0) as u64);
        }
        let input = typst_input(source, file, root)?;
        let done = tabellion_typst::convert(&input)?;
        let warnings: Vec<String> = done.warnings.iter().map(|w| w.to_string()).collect();
        let content: serde_json::Value = serde_json::from_str(&done.content.to_json())
            .map_err(|e| Fail::invalid(e.to_string()))?;
        json(&serde_json::json!({ "content": content, "warnings": warnings }))
    })
}

/// A table style bound in Typst source, in the content model's JSON form.
#[extendr]
fn typst_style(source: &str, file: Option<&str>, name: &str) -> Robj {
    guard(|| {
        let input = typst_input(source, file, None)?;
        let def = tabellion_typst::table_style(&input, name)?;
        json(&def)
    })
}

/// One view in its JSON shape.
#[extendr]
fn doc_view(doc: Robj, name: &str) -> Robj {
    guard(|| {
        with_session(&doc, |d| {
            let sha = d.document().sha256();
            let v = d.views()?;
            let value = match name {
                "blocks" => serde_json::to_value(v.blocks()),
                "paragraphs" => serde_json::to_value(v.paragraphs()),
                "styles" => serde_json::to_value(v.styles().iter().collect::<Vec<_>>()),
                "tables" => serde_json::to_value(v.tables()),
                "fields" => serde_json::to_value(v.fields()),
                "comments" => serde_json::to_value(v.comments()),
                "revisions" => serde_json::to_value(v.revisions()),
                "images" => serde_json::to_value(v.images()),
                "bookmarks" => serde_json::to_value(v.bookmarks()),
                "notes" => serde_json::to_value(v.notes()),
                "sections" => serde_json::to_value(v.sections()),
                "content_controls" => serde_json::to_value(v.content_controls()),
                other => return Err(Fail::invalid(format!("{other:?} is not a view"))),
            }
            .map_err(|e| Fail {
                kind: "internal",
                message: e.to_string(),
            })?;
            json(&serde_json::json!({ "sha256": sha, name: value }))
        })
    })
}

/// The text a reader sees.
#[extendr]
fn doc_text(doc: Robj, revisions: &str) -> Robj {
    guard(|| {
        let revisions = match revisions {
            "accepted" => Revisions::Accepted,
            "rejected" => Revisions::Rejected,
            "current" => Revisions::Current,
            other => {
                return Err(Fail::invalid(format!(
                    "{other:?} is not a view of revisions"
                )));
            }
        };
        with_session(&doc, |d| {
            Ok(Robj::from(d.views()?.text(&TextOptions {
                revisions,
                ..TextOptions::default()
            })))
        })
    })
}

/// Replaces literal text in every story but comments, or in the block a
/// locator names; tracked with an author.
#[extendr]
fn doc_replace(
    doc: Robj,
    find: &str,
    with: &str,
    locator: Option<&str>,
    author: Option<&str>,
    date: Option<&str>,
) -> Robj {
    guard(|| {
        let rev = track(author, date)?;
        with_doc(&doc, |d| {
            nebu_docx::revise::validate(find, with, rev.as_ref())?;
            let block = match locator {
                Some(l) => {
                    let l: Locator = l.parse()?;
                    Some(d.views()?.locate(&l)?.id)
                }
                None => None,
            };
            let targets: Vec<nebu_docx::Paragraph> = d
                .views()?
                .paragraphs()
                .iter()
                .filter(|p| p.location.story != nebu_docx::StoryKind::Comment)
                .filter(|p| block.is_none() || p.location.block == block)
                .cloned()
                .collect();
            let nodes: Vec<nebu_docx::xml::NodeId> = targets.iter().map(|p| p.node).collect();
            let report = nebu_docx::revise::replace_all(d, &nodes, find, with, rev.as_ref())?;
            if !report.refused.is_empty() {
                let refused: Vec<String> = report
                    .refused
                    .iter()
                    .map(|(node, error)| {
                        let at = targets
                            .iter()
                            .find(|p| p.node == *node)
                            .map(|p| format!("{:?} paragraph {}", p.location.story, p.index))
                            .unwrap_or_default();
                        format!("{at} ({error})")
                    })
                    .collect();
                return Err(Fail::invalid(format!(
                    "the replacement is refused in {}",
                    refused.join(", ")
                )));
            }
            let n: usize = report.replaced.iter().map(|(_, n)| n).sum();
            Ok(Robj::from(n as i32))
        })
    })
}

/// Accepts or rejects tracked changes, of one author or of all.
#[extendr]
fn doc_settle(doc: Robj, accept: bool, author: Option<&str>) -> Robj {
    guard(|| {
        with_doc(&doc, |d| {
            Ok(Robj::from(
                nebu_docx::revise::settle(d, accept, author)? as i32
            ))
        })
    })
}

/// Recomputes field results without Word.
#[extendr]
fn doc_update_fields(doc: Robj) -> Robj {
    guard(|| with_doc(&doc, |d| Ok(Robj::from(d.update_fields()? as i32))))
}

/// New values in an existing table, cell by cell: `rows` is a JSON array
/// of rows of strings for the grid, the header row included. Only cells
/// whose text differs change; a cell that is not one paragraph of plain
/// text is left, with the reason in the report.
#[extendr]
fn doc_set_cells(
    doc: Robj,
    locator: &str,
    rows: &str,
    author: Option<&str>,
    date: Option<&str>,
) -> Robj {
    guard(|| {
        let rows: Vec<Vec<Option<String>>> =
            serde_json::from_str(rows).map_err(|e| Fail::invalid(e.to_string()))?;
        let rev = track(author, date)?;
        json(&with_doc(&doc, |d| {
            set_cells(d, locator, &rows, rev.as_ref())
        })?)
    })
}

fn set_cells(
    d: &mut Document,
    locator: &str,
    rows: &[Vec<Option<String>>],
    rev: Option<&Track>,
) -> Fallible<serde_json::Value> {
    let l: Locator = locator.parse()?;
    let views = d.views()?;
    let block = views.locate(&l)?;
    if block.kind != nebu_docx::BlockKind::Table {
        return Err(Fail::invalid(format!("{locator} names no table")));
    }
    let id = block.id;
    let table = views
        .tables()
        .iter()
        .find(|t| t.id == Some(id) && t.parent.is_none())
        .ok_or_else(|| Fail::invalid(format!("{locator} names no table")))?
        .clone();
    if rows.len() != table.row_count || rows.iter().any(|r| r.len() != table.column_count) {
        return Err(Fail::invalid(format!(
            "the table is {} × {}; the data are {} × {}",
            table.row_count,
            table.column_count,
            rows.len(),
            rows.first().map_or(0, Vec::len)
        )));
    }
    let paragraphs: Vec<nebu_docx::Paragraph> = views
        .paragraphs()
        .iter()
        .filter(|p| p.cell.as_ref().is_some_and(|c| c.table == table.index))
        .cloned()
        .collect();
    let mut changed = 0;
    let mut left: Vec<String> = Vec::new();
    let mut work: Vec<(nebu_docx::xml::NodeId, String, String)> = Vec::new();
    for cell in &table.cells {
        let Some(want) = rows[cell.row][cell.column].clone() else {
            continue;
        };
        if want == cell.text {
            continue;
        }
        let paras: Vec<&nebu_docx::Paragraph> = paragraphs
            .iter()
            .filter(|p| {
                p.cell
                    .as_ref()
                    .is_some_and(|c| c.row == cell.row && c.column == cell.column)
            })
            .collect();
        let plain = paras.len() == 1
            && paras[0]
                .content
                .iter()
                .all(|i| matches!(i, nebu_docx::Inline::Text { .. }));
        if !plain {
            left.push(format!(
                "row {}, column {}: the cell is not one paragraph of plain text",
                cell.row + 1,
                cell.column + 1
            ));
            continue;
        }
        work.push((paras[0].node, cell.text.clone(), want));
    }
    for (node, old, new) in work {
        if old.is_empty() {
            let content = Content {
                blocks: vec![Block::Paragraph {
                    style: None,
                    align: None,
                    content: vec![Inline::text(&new)],
                }],
                table_styles: vec![],
            };
            let mut opts = WriteOptions::for_content(&content, None);
            opts.track = rev.cloned();
            d.insert(Place::Replace(node), &content.blocks, &opts)?;
        } else if new.is_empty() {
            nebu_docx::revise::replace_in_paragraph(d, node, &old, "", rev)?;
        } else {
            nebu_docx::revise::replace_in_paragraph(d, node, &old, &new, rev)?;
        }
        changed += 1;
    }
    Ok(serde_json::json!({ "changed": changed, "left": left }))
}

/// Panics on purpose, to show that a panic in the engine reaches R as an
/// error and the session goes on.
#[extendr]
fn engine_panic_probe() -> Robj {
    guard(|| panic!("the panic probe"))
}

extendr_module! {
    mod tabellion;
    fn doc_open;
    fn doc_close;
    fn doc_save;
    fn doc_insert;
    fn doc_add_table;
    fn typst_convert;
    fn typst_style;
    fn doc_view;
    fn doc_text;
    fn doc_replace;
    fn doc_settle;
    fn doc_update_fields;
    fn doc_set_cells;
    fn engine_panic_probe;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> EditSession {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let path = root
            .ancestors()
            .nth(4)
            .expect("the workspace root")
            .join("samples/report-template.docx");
        EditSession::open(path).unwrap()
    }

    #[test]
    fn builds_tables_from_columns() {
        let t = table_from_columns(
            &["Site".into(), "Pairs".into()],
            &[
                vec![Some("North".into()), None],
                vec![Some("41.5".into()), Some("3".into())],
            ],
            &["left".into(), "decimal".into()],
            true,
        )
        .unwrap();
        assert_eq!(t.rows.len(), 3);
        assert_eq!(t.header_rows, 1);
        assert_eq!(t.rows[0].cells[1].align, Some(Align::Right));
        assert_eq!(t.rows[1].cells[1].align, Some(Align::Decimal));
        assert!(table_from_columns(&[], &[], &[], true).is_err());
        assert!(table_from_columns(&["a".into()], &[vec![]], &["x".into()], true).is_err());
    }

    #[test]
    fn places_by_label_span_caption_and_table() {
        let mut d = sample();
        let c = Content::from_json(
            br#"[{"type": "table", "caption": [{"type": "text", "text": "Counts"}], "label": "tab-a",
                 "rows": [{"cells": [{"content": [{"type": "paragraph", "content": [{"type": "text", "text": "x"}]}]}]}]}]"#,
        )
        .unwrap();
        insert(&mut d, &c, "end", None, None, None, None).unwrap();
        assert_eq!(
            places(&mut d, "replace", Some("label:tab-a"))
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            places(&mut d, "before", Some("label:tab-a")).unwrap().len(),
            1
        );
        let e = places(&mut d, "before", Some("label:tab-b")).unwrap_err();
        assert!(e.message.contains("tab-a"), "{e:?}");
        let new = Content::from_json(
            br#"[{"type": "paragraph", "content": [{"type": "text", "text": "Gone."}]}]"#,
        )
        .unwrap();
        insert(
            &mut d,
            &new,
            "replace",
            Some("label:tab-a"),
            None,
            None,
            None,
        )
        .unwrap();
        let text = d.views().unwrap().text(&TextOptions::default());
        assert!(text.contains("Gone.") && !text.contains("Counts"), "{text}");
    }

    #[test]
    fn engine_errors_have_kinds() {
        let e: Fail = nebu_docx::Error::Invalid("x".into()).into();
        assert_eq!(e.kind, "invalid");
        assert!(track(Some(""), None).is_err());
        assert!(track(Some("Wren"), Some("yesterday")).is_err());
        assert_eq!(
            track(Some("Wren"), Some("2026-06-30T09:00:00Z"))
                .unwrap()
                .unwrap()
                .date,
            "2026-06-30T09:00:00Z"
        );
    }
}
