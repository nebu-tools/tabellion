#' Open a Word document
#'
#' Opens a template or an existing `.docx` file. The result is a handle to
#' the document held by the engine; the functions that change it take it
#' first and return it invisibly, so calls pipe. Nothing is written until
#' [save_docx()].
#'
#' @param path Path to a `.docx` file.
#' @return A `tabellion_doc`.
#' @export
#' @examples
#' doc <- open_docx(system.file("examples", "report-template.docx", package = "tabellion"))
#' doc
open_docx <- function(path) {
  check(is_string(path), "path is the path of one .docx file")
  path <- path.expand(path)
  handle <- engine("doc_open", path)
  structure(list(handle = handle, path = path), class = "tabellion_doc")
}

#' @export
print.tabellion_doc <- function(x, ...) {
  blocks <- docx_blocks(x)
  cat(sprintf("<tabellion document: %s, %d blocks>\n", basename(x$path), nrow(blocks)))
  invisible(x)
}

#' Save a Word document
#'
#' Writes the document. Every part and every XML node that no call changed
#' keeps its exact bytes; a document saved with no change is the file it
#' was opened from.
#'
#' @param doc A document from [open_docx()].
#' @param path Where to write the `.docx` file.
#' @return `doc`, invisibly.
#' @export
#' @examples
#' doc <- open_docx(system.file("examples", "report-template.docx", package = "tabellion"))
#' out <- tempfile(fileext = ".docx")
#' save_docx(doc, out)
save_docx <- function(doc, path) {
  check_doc(doc)
  check(is_string(path), "path is the path of one .docx file")
  engine("doc_save", doc$handle, path.expand(path))
  invisible(doc)
}

check_doc <- function(doc, call = sys.call(-1)) {
  check(inherits(doc, "tabellion_doc"), "doc is a document from open_docx()", call = call)
}
