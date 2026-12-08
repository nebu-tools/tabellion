#' Replace text
#'
#' Replaces every occurrence of literal text in the paragraphs a reader
#' sees: the body with its tables and text boxes, headers and footers,
#' footnotes and endnotes, or only the block `at` names. The new text takes
#' the formatting of the first run it replaces. With an author the
#' replacement is a tracked change. A match that would cut through a field,
#' a hyperlink or another object is refused, and nothing changes.
#'
#' @inheritParams add_paragraph
#' @param find The text to find.
#' @param with The text to put in its place; `""` deletes it.
#' @param at `NULL` for the whole document, or a place from [before()],
#'   [after()] or [replacing()] whose block alone is searched.
#' @return `doc`, invisibly; the number of replacements is its attribute
#'   `"replaced"` only in the returned value.
#' @export
#' @examples
#' doc <- open_docx(system.file("examples", "report-template.docx", package = "tabellion"))
#' replace_text(doc, "summary goes here", "survey found 41 pairs", author = "A. Lark")
replace_text <- function(doc, find, with, at = NULL, author = NULL, date = NULL) {
  check_doc(doc)
  check(is_string(find) && nzchar(find), "find is the text to find")
  check(is_string(with), "with is one string")
  locator <- if (is.null(at)) NULL else as_place(at)$locator
  n <- engine("doc_replace", doc$handle, find, with, locator, revision_author(author),
              revision_date(date))
  if (n == 0L) {
    warning(structure(class = c("tabellion_warning", "warning", "condition"),
                      list(message = sprintf("no text %s to replace", deparse(find)),
                           call = sys.call())))
  }
  invisible(doc)
}

#' Fill placeholders
#'
#' Replaces each `{{name}}` in the document, in the body, the headers and
#' footers and the notes, with its value, as text in the formatting the
#' placeholder had. A placeholder that holds a paragraph of its own, to be
#' filled with blocks, is filled with `at = "name"` in [add_table()],
#' [add_typst()] and the other functions that add content.
#'
#' @inheritParams add_paragraph
#' @param ... Values by name, such as `author = "A. Lark"`.
#' @param .author,.date With an author, each replacement is a tracked change
#'   by that person, at that date; see `author` and `date` in
#'   [add_paragraph()]. The dots in their names keep them apart from
#'   placeholders called `author` and `date`.
#' @export
#' @examples
#' doc <- open_docx(system.file("examples", "report-template.docx", package = "tabellion"))
#' fill_fields(doc, author = "A. Lark", date = "30 June 2026")
fill_fields <- function(doc, ..., .author = NULL, .date = NULL) {
  values <- list(...)
  check(length(values) > 0L && !is.null(names(values)) && all(nzchar(names(values))),
        "the values are given by name, such as author = \"A. Lark\"")
  for (name in names(values)) {
    value <- values[[name]]
    check(length(value) == 1L && !is.na(value), sprintf("%s is one value", name))
    replace_text(doc, paste0("{{", name, "}}"), as.character(value), author = .author,
                 date = .date)
  }
  invisible(doc)
}

#' Accept or reject tracked changes
#'
#' Settles the tracked changes of one author, or of everyone: insertions,
#' deletions, moves, and inserted or deleted paragraph marks and table
#' rows. Accepting keeps what was inserted and removes what was deleted;
#' rejecting does the opposite. Formatting changes stay for Word.
#'
#' @inheritParams add_paragraph
#' @param author Only this author's changes; `NULL` for everyone's.
#' @export
#' @examples
#' doc <- open_docx(system.file("examples", "report-template.docx", package = "tabellion"))
#' add_paragraph(doc, "A late count.", author = "A. Lark")
#' accept_revisions(doc, author = "A. Lark")
#' nrow(docx_revisions(doc))
accept_revisions <- function(doc, author = NULL) {
  check_doc(doc)
  engine("doc_settle", doc$handle, TRUE, revision_author(author))
  invisible(doc)
}

#' @rdname accept_revisions
#' @export
reject_revisions <- function(doc, author = NULL) {
  check_doc(doc)
  engine("doc_settle", doc$handle, FALSE, revision_author(author))
  invisible(doc)
}

#' Update field results
#'
#' Computes without Word the results Word shows after updating fields:
#' caption numbers (`SEQ`), cross-references (`REF`, including paragraph
#' numbers `\n`, `\r`, `\w`), note references (`NOTEREF`), style references
#' (`STYLEREF` in body, headers and footers), and tables of contents and
#' figures (`TOC`). Page numbers and dates keep their results until Word
#' updates them. The functions that add content already update the fields
#' they affect.
#'
#' @inheritParams add_paragraph
#' @export
#' @examples
#' doc <- open_docx(system.file("examples", "report-template.docx", package = "tabellion"))
#' update_fields(doc)
update_fields <- function(doc) {
  check_doc(doc)
  engine("doc_update_fields", doc$handle)
  invisible(doc)
}
