view <- function(doc, name, call = sys.call(-1)) {
  check_doc(doc, call = call)
  json <- engine("doc_view", doc$handle, name, call = call)
  from_json(json)[[name]]
}

# A data frame from items of a view: one column per field, NA where an
# item has none.
frame <- function(items, fields) {
  cols <- lapply(fields, function(f) {
    values <- lapply(items, function(i) {
      v <- f$get(i)
      if (is.null(v)) NA else v
    })
    v <- unlist(values, use.names = FALSE)
    if (is.null(v)) v <- f$empty
    methods::as(v, class(f$empty))
  })
  names(cols) <- vapply(fields, function(f) f$name, "")
  as.data.frame(cols, stringsAsFactors = FALSE)
}

field <- function(name, get, empty = character()) list(name = name, get = get, empty = empty)
key <- function(name, empty = character(), as = name) field(as, function(i) i[[name]], empty)

#' Read the blocks of a document
#'
#' @inheritParams add_paragraph
#' @return A data frame with one row per top-level block of the body: `id`
#'   (`p:...` for a paragraph Word saved, `t:...` for a table, else `#index`),
#'   `kind` (`paragraph`, `table`, `content_control`, `section`, `bookmark`
#'   or `other`), `style` (the style id), `style_name` (the name Word
#'   shows), `level` (the outline level of a heading), `list` (the list
#'   number or bullet Word shows) and `text`.
#' @export
#' @examples
#' doc <- open_docx(system.file("examples", "report-template.docx", package = "tabellion"))
#' docx_blocks(doc)
docx_blocks <- function(doc) {
  frame(view(doc, "blocks"), list(
    key("id"), key("kind"), key("style"), key("style_name"), key("level", integer()),
    key("list"), key("text")
  ))
}

#' Read the tables of a document as data frames
#'
#' One data frame per table, nested tables included, in document order.
#' With `header`, the first row gives the column names. With `convert`,
#' each column takes the type its text reads as: numbers, integers,
#' logical values, dates in the form `2026-06-30`, or text; empty cells are
#' `NA` in columns of numbers. A merged cell's text stands in its first
#' grid position, and the positions it covers are `NA`.
#'
#' @inheritParams add_paragraph
#' @param header `TRUE` when the first row holds the column names.
#' @param convert `TRUE` to give columns their types; `FALSE` for text.
#' @param decimal_mark The decimal mark numbers use.
#' @return A list of data frames, each with the attributes `id` (the
#'   table's block id) and `style` (its table style id).
#' @export
#' @examples
#' doc <- open_docx(system.file("examples", "report-template.docx", package = "tabellion"))
#' add_table(doc, data.frame(Site = c("North", "East"), Pairs = c(41.5, 33)))
#' str(docx_tables(doc)[[1]])
docx_tables <- function(doc, header = TRUE, convert = TRUE, decimal_mark = ".") {
  lapply(view(doc, "tables"), function(t) {
    rows <- lapply(t$rows, function(r) vapply(r, function(v) if (is.null(v)) NA_character_ else v, ""))
    width <- t$column_count
    m <- matrix(NA_character_, nrow = length(rows), ncol = width)
    for (i in seq_along(rows)) m[i, seq_along(rows[[i]])] <- rows[[i]]
    names <- paste0("V", seq_len(width))
    if (header && nrow(m) > 0L) {
      names <- ifelse(is.na(m[1, ]) | m[1, ] == "", names, m[1, ])
      names <- make.unique(names)
      m <- m[-1, , drop = FALSE]
    }
    df <- as.data.frame(m, stringsAsFactors = FALSE)
    names(df) <- names
    if (convert) df[] <- lapply(df, typed, decimal_mark = decimal_mark)
    attr(df, "id") <- if (is.null(t$id)) NA_character_ else t$id
    attr(df, "style") <- if (is.null(t$style)) NA_character_ else t$style
    df
  })
}

typed <- function(x, decimal_mark) {
  v <- x[!is.na(x) & nzchar(trimws(x))]
  if (length(v) == 0L) return(x)
  if (all(grepl("^\\d{4}-\\d{2}-\\d{2}$", v))) {
    d <- as.Date(x, optional = TRUE)
    if (!anyNA(d[!is.na(x) & nzchar(x)])) return(d)
  }
  numeric_text <- gsub("\u2212", "-", trimws(x))
  if (decimal_mark != ".") numeric_text <- gsub(decimal_mark, ".", numeric_text, fixed = TRUE)
  numeric_text[!nzchar(numeric_text)] <- NA
  converted <- utils::type.convert(numeric_text, as.is = TRUE, na.strings = c("NA", ""))
  if (is.numeric(converted) || is.logical(converted)) return(converted)
  x
}

#' Read the text of a document
#'
#' @inheritParams add_paragraph
#' @param revisions `"accepted"` for the text with tracked changes
#'   accepted, `"rejected"` with them rejected, or `"current"` with
#'   deleted and inserted text both.
#' @return A character vector, one element per paragraph; a table's rows
#'   are lines of cells separated by tabs.
#' @export
#' @examples
#' doc <- open_docx(system.file("examples", "report-template.docx", package = "tabellion"))
#' docx_text(doc)
docx_text <- function(doc, revisions = c("accepted", "rejected", "current")) {
  check_doc(doc)
  revisions <- match.arg(revisions)
  text <- engine("doc_text", doc$handle, revisions)
  if (!nzchar(text)) return(character())
  strsplit(sub("\n$", "", text), "\n", fixed = TRUE)[[1]]
}

#' Read fields, comments, revisions, pictures and styles
#'
#' @inheritParams add_paragraph
#' @return A data frame:
#'
#' - `docx_fields()`: `index`, `kind`, `code`, `result`, `story`, `block`;
#' - `docx_comments()`: `id`, `author`, `initials`, `date`, `text`, `anchor`
#'   (the text it is about), `parent` (the comment it answers), `done`;
#' - `docx_revisions()`: `index`, `kind` (such as `insertion` or
#'   `deletion`), `target`, `author`, `date`, `text`, `story`, `block`;
#' - `docx_images()`: `index`, `placement`, `part`, `content_type`,
#'   `width` and `height` in points, `name`, `title`, `alt`, `block`;
#' - `docx_styles()`: `id`, `name`, `display_name` (the name Word shows),
#'   `kind`, `built_in`.
#' @name docx_read
#' @examples
#' doc <- open_docx(system.file("examples", "report-template.docx", package = "tabellion"))
#' add_paragraph(doc, "A late count.", author = "A. Lark", date = "2026-06-30 09:00")
#' docx_revisions(doc)
#' docx_fields(doc)
#' docx_comments(doc)
#' docx_images(doc)
#' subset(docx_styles(doc), kind == "table")
NULL

loc <- function(part) field(part, function(i) i$location[[part]])

#' @rdname docx_read
#' @export
docx_fields <- function(doc) {
  frame(view(doc, "fields"), list(key("index", integer()), key("kind"), key("code"),
                                  key("result"), loc("story"), loc("block")))
}

#' @rdname docx_read
#' @export
docx_comments <- function(doc) {
  frame(view(doc, "comments"), list(key("id"), key("author"), key("initials"), key("date"),
                                    key("text"), key("anchor"), key("parent"),
                                    key("done", logical())))
}

#' @rdname docx_read
#' @export
docx_revisions <- function(doc) {
  frame(view(doc, "revisions"), list(key("index", integer()), key("kind"), key("target"),
                                     key("author"), key("date"), key("text"), loc("story"),
                                     loc("block")))
}

#' @rdname docx_read
#' @export
docx_images <- function(doc) {
  frame(view(doc, "images"), list(key("index", integer()), key("placement"), key("part"),
                                  key("content_type"), key("width", numeric()),
                                  key("height", numeric()), key("name"), key("title"),
                                  key("alt"), loc("block")))
}

#' @rdname docx_read
#' @export
docx_styles <- function(doc) {
  frame(view(doc, "styles"), list(key("id"), key("name"), key("display_name"), key("kind"),
                                  key("built_in", logical())))
}
