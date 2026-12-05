#' Text with formatting, references, links and notes
#'
#' These make pieces of a line of text for [add_paragraph()],
#' [add_heading()], [add_list()] and captions. Plain strings are text;
#' the pieces mark text or stand for something else in the line.
#'
#' - `bold()`, `italic()`, `underline()`, `strike()`, `code()`: text with
#'   that mark; they nest.
#' - `ref()`: a cross-reference to a label of a caption, heading or
#'   numbered equation. It is a Word `REF` field that shows "Table 2", the
#'   heading's text or "Equation (1)", and Word updates it.
#' - `link()`: a hyperlink to an address.
#' - `footnote()`: a Word footnote with this text.
#'
#' @param ... Strings and pieces.
#' @param label A label given to a caption, heading or equation.
#' @param url The address.
#' @return A `tabellion_inline`.
#' @name text-pieces
#' @examples
#' bold("North site")
#' list("The counts are in ", ref("tab-sites"), ".", footnote("Counted at dawn."))
NULL

inline <- function(x) structure(x, class = "tabellion_inline")

marked <- function(mark, pieces) {
  inline(list(type = "marks", mark = mark, content = pieces))
}

#' @rdname text-pieces
#' @export
bold <- function(...) marked("bold", list(...))

#' @rdname text-pieces
#' @export
italic <- function(...) marked("italic", list(...))

#' @rdname text-pieces
#' @export
underline <- function(...) marked("underline", list(...))

#' @rdname text-pieces
#' @export
strike <- function(...) marked("strike", list(...))

#' @rdname text-pieces
#' @export
code <- function(...) marked("code", list(...))

#' @rdname text-pieces
#' @export
ref <- function(label) {
  check(is_string(label), "label is one string")
  inline(list(type = "reference", label = label))
}

#' @rdname text-pieces
#' @export
link <- function(url, ...) {
  check(is_string(url), "url is one string")
  pieces <- list(...)
  if (length(pieces) == 0L) pieces <- list(url)
  inline(list(type = "link", target = list(url = url), content = pieces))
}

#' @rdname text-pieces
#' @export
footnote <- function(...) inline(list(type = "footnote", content = list(...)))

# Pieces of text as the content model's inlines.
inlines_json <- function(x, marks = list(), call = sys.call(-1)) {
  if (is.null(x)) return(list())
  if (inherits(x, "tabellion_inline")) x <- list(x)
  if (is.character(x)) x <- as.list(x)
  check(is.list(x), "text is strings and pieces such as bold() or ref()", call = call)
  out <- list()
  for (piece in x) {
    if (is.character(piece)) {
      for (s in piece) {
        check(!is.na(s), "text has no missing values", call = call)
        item <- list(type = "text", text = s)
        if (length(marks)) item$marks <- marks
        out[[length(out) + 1L]] <- item
      }
    } else if (inherits(piece, "tabellion_inline")) {
      out <- c(out, piece_json(piece, marks, call))
    } else if (is.numeric(piece) || is.logical(piece)) {
      out <- c(out, inlines_json(as.character(piece), marks, call))
    } else if (is.list(piece)) {
      out <- c(out, inlines_json(piece, marks, call))
    } else {
      abort("invalid", sprintf("%s is not text", class(piece)[1]), call = call)
    }
  }
  out
}

piece_json <- function(p, marks, call) {
  switch(p$type,
    marks = {
      marks[[p$mark]] <- TRUE
      inlines_json(p$content, marks, call)
    },
    reference = list(list(type = "reference", label = p$label)),
    link = list(list(type = "link", target = p$target,
                     content = inlines_json(p$content, marks, call))),
    footnote = list(list(type = "footnote", content = list(
      list(type = "paragraph", content = inlines_json(p$content, list(), call))
    ))),
    abort("invalid", "unknown piece of text", call = call)
  )
}

# Writes blocks at a place.
write_blocks <- function(doc, blocks, at, author, date, files = NULL, table_styles = list(),
                         call = sys.call(-1)) {
  check_doc(doc, call = call)
  at <- as_place(at, call = call)
  content <- list(blocks = blocks)
  if (length(table_styles)) content$table_styles <- table_styles
  engine("doc_insert", doc$handle, to_json(content), at$position, at$locator,
         revision_author(author, call), revision_date(date, call), files, call = call)
}

#' Add a paragraph
#'
#' @param doc A document from [open_docx()].
#' @param ... The text: strings and pieces such as [bold()], [ref()],
#'   [link()] and [footnote()].
#' @param style A paragraph style of the document, by the name Word shows
#'   or its id; `NULL` for body text.
#' @param align `NULL` for the style's alignment, or `"left"`, `"center"`,
#'   `"right"` or `"justify"`.
#' @param at Where: see [places].
#' @param author With an author, the paragraph is a tracked insertion by
#'   that person.
#' @param date The date of the tracked change: a date-time, a date, or a
#'   string such as `"2026-06-30 09:00"`, in UTC; `NULL` for now.
#' @return `doc`, invisibly.
#' @export
#' @examples
#' doc <- open_docx(system.file("examples", "report-template.docx", package = "tabellion"))
#' add_paragraph(doc, "Wrens sang at ", bold("every"), " site.", at = after(heading = "Summary"))
#' add_paragraph(doc, "Checked again in June.", author = "A. Lark")
add_paragraph <- function(doc, ..., style = NULL, align = NULL, at = end(), author = NULL,
                          date = NULL) {
  block <- list(type = "paragraph", content = inlines_json(list(...)))
  if (!is.null(style)) {
    check(is_string(style), "style is the name of one paragraph style")
    block$style <- style
  }
  if (!is.null(align)) {
    check(is_string(align) && align %in% c("left", "center", "right", "justify"),
          "align is left, center, right or justify")
    block$align <- align
  }
  write_blocks(doc, list(block), at, author, date)
  invisible(doc)
}

#' Add a heading
#'
#' The heading takes the document's style for its level, such as Heading 2.
#' With a label, [ref()] in later text refers to it.
#'
#' @inheritParams add_paragraph
#' @param level 1 to 9.
#' @param label A label for cross-references: up to 35 letters, digits,
#'   `-` and `_`, starting with a letter.
#' @export
#' @examples
#' doc <- open_docx(system.file("examples", "report-template.docx", package = "tabellion"))
#' add_heading(doc, "Counts by site", level = 2, label = "sec-counts",
#'             at = before(heading = "Methods"))
add_heading <- function(doc, ..., level = 1, label = NULL, at = end(), author = NULL,
                        date = NULL) {
  check(is.numeric(level) && length(level) == 1L && level %in% 1:9, "level is 1 to 9")
  block <- list(type = "heading", level = as.integer(level), content = inlines_json(list(...)))
  if (!is.null(label)) block$label <- label
  write_blocks(doc, list(block), at, author, date)
  invisible(doc)
}

#' Add a bulleted or numbered list
#'
#' Each item is a string or pieces of text. A list among the items is a
#' list one level deeper, under the item before it. A numbered list starts
#' at 1.
#'
#' @inheritParams add_paragraph
#' @param items The items: a character vector, or a list of items and
#'   nested lists.
#' @param ordered `TRUE` for a numbered list.
#' @export
#' @examples
#' doc <- open_docx(system.file("examples", "report-template.docx", package = "tabellion"))
#' add_list(doc, list("Walk the transect at dawn", list("slowly", "stopping every 100 m"),
#'                    "Count singing males as pairs"), ordered = TRUE)
add_list <- function(doc, items, ordered = FALSE, at = end(), author = NULL, date = NULL) {
  check(isTRUE(ordered) || isFALSE(ordered), "ordered is TRUE or FALSE")
  write_blocks(doc, list(list_json(items, ordered)), at, author, date)
  invisible(doc)
}

list_json <- function(items, ordered, call = sys.call(-1)) {
  if (is.character(items)) items <- as.list(items)
  check(is.list(items) && length(items) > 0L, "items is a character vector or a list", call = call)
  out <- list()
  for (item in items) {
    nested <- is.list(item) && !inherits(item, "tabellion_inline")
    if (nested) {
      check(length(out) > 0L, "a nested list follows the item it belongs to", call = call)
      check(is.null(out[[length(out)]]$list), "an item holds one nested list", call = call)
      nested <- list_json(item, ordered, call)
      nested$type <- NULL
      out[[length(out)]]$list <- nested
    } else {
      out[[length(out) + 1L]] <- list(content = inlines_json(item, call = call))
    }
  }
  list(type = "list", ordered = ordered, items = out)
}

#' Add a page break
#'
#' @inheritParams add_paragraph
#' @export
#' @examples
#' doc <- open_docx(system.file("examples", "report-template.docx", package = "tabellion"))
#' add_page_break(doc, at = before(heading = "Methods"))
add_page_break <- function(doc, at = end(), author = NULL, date = NULL) {
  write_blocks(doc, list(list(type = "page_break")), at, author, date)
  invisible(doc)
}

#' Add a picture
#'
#' PNG, JPEG, GIF or SVG; an SVG needs a PNG `fallback`, which Word shows
#' where it cannot draw SVG. Without a size the picture keeps its own, or
#' the text width if it is wider. With a caption it is a figure: the
#' caption below it is numbered with a Word `SEQ` field, and with a label
#' [ref()] in later text refers to it.
#'
#' @inheritParams add_paragraph
#' @param path The picture file.
#' @param caption The caption text after "Figure 1: ", as a string or
#'   pieces of text, or `NULL`.
#' @param label A label for cross-references; needs a caption.
#' @param alt The alternative text.
#' @param width,height The size in centimetres; one of them keeps the
#'   proportions.
#' @param fallback For an SVG, the PNG file Word shows in its place.
#' @export
#' @examples
#' doc <- open_docx(system.file("examples", "report-template.docx", package = "tabellion"))
#' wren <- system.file("examples", "wren.png", package = "tabellion")
#' add_image(doc, wren, caption = "A wren at the north site", label = "fig-wren",
#'           alt = "A wren on a branch", width = 4)
add_image <- function(doc, path, caption = NULL, label = NULL, alt = NULL, width = NULL,
                      height = NULL, fallback = NULL, at = end(), author = NULL, date = NULL) {
  check(is_string(path) && file.exists(path), "path is an existing picture file")
  image <- list(file = basename(path))
  files <- normalizePath(dirname(path))
  if (!is.null(fallback)) {
    check(is_string(fallback) && file.exists(fallback), "fallback is an existing PNG file")
    check(normalizePath(dirname(fallback)) == files,
          "fallback is a PNG file next to the picture")
    image$fallback <- list(file = basename(fallback))
  }
  cm <- function(x, what) {
    if (is.null(x)) return(NULL)
    check(is.numeric(x) && length(x) == 1L && x > 0, sprintf("%s is a length in cm", what))
    x / 2.54 * 72
  }
  image$width <- cm(width, "width")
  image$height <- cm(height, "height")
  if (!is.null(alt)) image$alt <- alt
  block <- if (is.null(caption)) {
    check(is.null(label), "a label needs a caption, which numbers the figure")
    list(type = "image", image = image)
  } else {
    b <- list(type = "figure", image = image, caption = inlines_json(caption))
    if (!is.null(label)) b$label <- label
    b
  }
  write_blocks(doc, list(block), at, author, date, files = files)
  invisible(doc)
}

#' Add a plot
#'
#' Draws a plot into a PNG file and adds it as a picture, by
#' [add_image()]. `plot` is a function that draws with base graphics, or
#' an object that draws when printed, such as a ggplot.
#'
#' @inheritParams add_image
#' @param plot A function that draws, or an object with a `print` method
#'   that draws.
#' @param width,height The size in centimetres.
#' @param dpi The resolution of the PNG file.
#' @export
#' @examples
#' doc <- open_docx(system.file("examples", "report-template.docx", package = "tabellion"))
#' pairs <- c(North = 41.5, East = 33, South = 52.5)
#' add_plot(doc, function() barplot(pairs), width = 12, height = 7,
#'          caption = "Breeding pairs by site", label = "fig-pairs")
add_plot <- function(doc, plot, width = 15, height = 10, dpi = 300, caption = NULL,
                     label = NULL, alt = NULL, at = end(), author = NULL, date = NULL) {
  check(is.numeric(width) && is.numeric(height) && width > 0 && height > 0,
        "width and height are lengths in cm")
  file <- tempfile(fileext = ".png")
  on.exit(unlink(file), add = TRUE)
  grDevices::png(file, width = width, height = height, units = "cm", res = dpi)
  drawn <- tryCatch({
    if (is.function(plot)) plot() else print(plot)
    TRUE
  }, finally = grDevices::dev.off())
  add_image(doc, file, caption = caption, label = label, alt = alt, width = width,
            at = at, author = author, date = date)
}
