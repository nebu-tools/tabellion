#' Add Typst content
#'
#' Typst source, often built in R with [sprintf()] or [paste()], becomes
#' Word content in the document's styles. The source is evaluated by
#' Typst, so `let`, loops, functions, imports, set rules and show rules
#' apply. Headings take the document's heading styles; lists, tables,
#' figures with captions, cross-references (`@label`, as Word `REF`
#' fields), footnotes, links and math (as Office Math) become their Word
#' forms. A table drawn with `styled-table` of the `tabellion` Typst
#' package takes that table style.
#'
#' Typst that has no Word form is an error of class
#' `tabellion_error_typst_unsupported` that names the construct and its
#' line and column; an error Typst reports is of class
#' `tabellion_error_typst`. What is left to Word's styles, such as vertical
#' spacing, gives a warning of class `tabellion_warning`.
#'
#' @section What bounds an evaluation:
#' Typst source is a program, and it runs inside the R session; Typst has
#' no way to stop it from outside. Tabellion reads files only under the
#' source's directory (or `dir`), refuses a symbolic link that leads out of
#' it, reads at most 1,000 files of at most 64 MiB each, and imports no
#' package but the built-in `@local/tabellion`; nothing is downloaded.
#' Typst's own limits on loop iterations and call depth apply. The mapping
#' counts what it builds and stops with an error of class
#' `tabellion_error_limit` at the engine's limits (4 million blocks,
#' inlines, rows and cells; 256 MiB of text). Time and memory are not
#' bounded in the session: set `timeout` or `max_memory` to run the
#' evaluation in a child R process of its own, which is stopped at the
#' limit with an error of class `tabellion_error_limit`. The child loads
#' the installed package, so this needs tabellion installed, not loaded
#' from its sources, and costs the start of an R process (about a
#' second).
#'
#' @inheritParams add_paragraph
#' @param source Typst source as a character vector, whose elements are
#'   joined by line ends, or a file from [typst_file()]. Source given as
#'   text reads files, such as pictures, relative to `dir`.
#' @param dir The directory that pictures and imports of source given as
#'   text are relative to; `NULL` to read no files.
#' @param timeout Seconds the evaluation may take, rounded up to whole
#'   seconds, or `NULL` for no limit.
#' @param max_memory Megabytes of memory the evaluation may hold, or `NULL`
#'   for no limit.
#' @export
#' @examples
#' doc <- open_docx(system.file("examples", "report-template.docx", package = "tabellion"))
#' best <- "South"
#' add_typst(doc, c(
#'   "= Counts <sec-counts>",
#'   sprintf("The most pairs were at *%s*.#footnote[Counted from song.]", best),
#'   "",
#'   "$ overline(x) = 1/n sum_(i=1)^n x_i $ <eq-mean>",
#'   "",
#'   "@eq-mean gives the mean count."
#' ), at = before(heading = "Methods"))
add_typst <- function(doc, source, at = end(), author = NULL, date = NULL, dir = NULL,
                      timeout = NULL, max_memory = NULL) {
  check_doc(doc)
  if (inherits(source, "tabellion_typst_file")) {
    file <- unclass(source)
    text <- ""
    root <- NULL
  } else {
    check(is.character(source) && length(source) >= 1L && !anyNA(source),
          "source is Typst source as text, or a file from typst_file()")
    file <- NULL
    text <- paste(source, collapse = "\n")
    root <- if (is.null(dir)) NULL else normalizePath(dir, mustWork = TRUE)
  }
  check(is.null(timeout) || (is.numeric(timeout) && length(timeout) == 1L &&
                              !is.na(timeout) && timeout > 0),
        "timeout is a number of seconds above 0, or NULL")
  check(is.null(max_memory) || (is.numeric(max_memory) && length(max_memory) == 1L &&
                                 !is.na(max_memory) && max_memory > 0),
        "max_memory is a number of megabytes above 0, or NULL")
  converted <- if (is.null(timeout) && is.null(max_memory)) {
    engine("typst_convert", text, file, root, NULL)
  } else {
    typst_in_child(text, file, root, timeout, max_memory)
  }
  converted <- from_json(converted)
  for (w in converted$warnings) {
    warning(structure(class = c("tabellion_warning", "warning", "condition"),
                      list(message = w, call = sys.call())))
  }
  content <- converted$content
  files <- if (!is.null(file)) dirname(file) else root
  check_doc(doc)
  at <- as_place(at)
  engine("doc_insert", doc$handle, to_json(content), at$position, at$locator,
         revision_author(author), revision_date(date), files)
  invisible(doc)
}

#' A Typst file
#'
#' Marks a path as a Typst file for [add_typst()]. Pictures and imports in
#' the file are read relative to it, and only from its directory.
#'
#' @param path The `.typ` file.
#' @return A `tabellion_typst_file`.
#' @export
#' @examples
#' typst_file(system.file("examples", "styles.typ", package = "tabellion"))
typst_file <- function(path) {
  check(is_string(path) && file.exists(path), "path is an existing .typ file")
  structure(normalizePath(path), class = "tabellion_typst_file")
}

#' @export
print.tabellion_typst_file <- function(x, ...) {
  cat(sprintf("<Typst file %s>\n", unclass(x)))
  invisible(x)
}

#' Escape text for Typst markup
#'
#' Puts a backslash before the characters that mean something in Typst
#' markup, so that values from data, such as a site called
#' `"North *new*"`, appear as written.
#'
#' @param x A character vector.
#' @return `x` escaped.
#' @export
#' @examples
#' sprintf("Site: %s.", typst_escape("North *new* #2"))
typst_escape <- function(x) {
  gsub("([\\\\*_`$#@<>\\[\\]=~/'\"-])", "\\\\\\1", as.character(x), perl = TRUE)
}

typst_source_file <- function(source) {
  if (inherits(source, "tabellion_typst_file")) return(unclass(source))
  if (length(source) == 1L && grepl("\\.typ$", source) && file.exists(source)) {
    return(normalizePath(source))
  }
  NULL
}

# Converts Typst in a child R process of its own, which loads the installed
# package and is stopped at the time limit; the memory limit is held by the
# engine's allocator in the child. Returns what typst_convert returns, or
# signals the child's error with its kind.
typst_in_child <- function(text, file, root, timeout, max_memory, call = sys.call(-1)) {
  lib <- dirname(getNamespaceInfo("tabellion", "path"))
  check(file.exists(file.path(lib, "tabellion", "Meta", "package.rds")),
        "timeout and max_memory need tabellion installed, not loaded from its sources",
        call = call)
  tmp <- tempfile("tabellion-typst-")
  dir.create(tmp)
  on.exit(unlink(tmp, recursive = TRUE), add = TRUE)
  input <- file.path(tmp, "in.rds")
  output <- file.path(tmp, "out.rds")
  errors <- file.path(tmp, "stderr.txt")
  saveRDS(list(lib = lib, text = text, file = file, root = root,
               max_memory = if (is.null(max_memory)) NULL else as.numeric(max_memory)),
          input)
  script <- file.path(tmp, "child.R")
  writeLines(c(
    "args <- commandArgs(trailingOnly = TRUE)",
    "x <- readRDS(args[[1]])",
    "suppressPackageStartupMessages(library(tabellion, lib.loc = x$lib))",
    "out <- .Call('wrap__typst_convert', x$text, x$file, x$root, x$max_memory,",
    "             PACKAGE = 'tabellion')",
    "saveRDS(out, args[[2]])"
  ), script)
  rscript <- file.path(R.home("bin"), if (.Platform$OS.type == "windows") "Rscript.exe" else "Rscript")
  status <- suppressWarnings(system2(
    rscript, c("--vanilla", shQuote(script), shQuote(input), shQuote(output)),
    stdout = FALSE, stderr = errors,
    timeout = if (is.null(timeout)) 0 else ceiling(timeout)
  ))
  said <- if (file.exists(errors)) paste(readLines(errors, warn = FALSE), collapse = "\n") else ""
  if (identical(as.integer(status), 124L)) {
    abort("limit", sprintf(
      "the Typst evaluation ran longer than %s s (timeout) and was stopped", ceiling(timeout)
    ), call = call)
  }
  if (!file.exists(output)) {
    if (grepl("memory allocation of", said, fixed = TRUE)) {
      abort("limit", sprintf(
        "the Typst evaluation needed more than %s MB (max_memory) and was stopped", max_memory
      ), call = call)
    }
    abort("internal", sprintf("the Typst evaluation stopped with status %s: %s", status, said),
          call = call)
  }
  out <- readRDS(output)
  if (!is.null(out$error)) abort(out$error, out$message, call = call)
  out$ok
}
