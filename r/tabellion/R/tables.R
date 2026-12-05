#' Add a data frame as a table
#'
#' The column names become the header row, which repeats on each page, and
#' each row of the data frame a row of the table. The table is written in
#' a real Word table style: one the document has, named as Word shows it,
#' or a definition from [table_style()] or [typst_table_style()], which is
#' added to the document's styles unless it has a style of that name. A
#' style name the document does not have is an error that lists the table
#' styles it has.
#'
#' Each column becomes text by its type:
#'
#' - numbers (double): with `digits`, that many decimals; without, the
#'   decimals the column needs, the same for every row, as [format()] gives
#'   them. `decimal_mark` and `big_mark` set the marks. They align right,
#'   or on the decimal mark when the style definition says
#'   `numbers = "decimal"`. Since Word aligns a decimal tab on the decimal
#'   symbol of the reader's region settings, a column whose numbers all
#'   have as many decimals is aligned right, which lines up the marks in
#'   every Word; only a column whose decimals differ gets the tab;
#' - integers: as they are, aligned right;
#' - durations (`difftime`): numbers with their unit; `hms` times as
#'   `01:02:03`; other classed numbers through their `format()` method;
#' - logical values: `TRUE` and `FALSE`, centred;
#' - dates: `2026-06-30`; date-times (`POSIXct` and `POSIXlt`):
#'   `2026-06-30 09:15`, with seconds when any has them, in the column's
#'   time zone and with its abbreviation when the column names one;
#'   aligned left;
#' - factors: their labels; character columns: as they are, converted to
#'   UTF-8; text that is not valid UTF-8 is an error that names the column
#'   and the row; aligned left;
#' - list columns: each element is one value of the types above, or
#'   `NULL` for an empty cell; anything longer is an error that names the
#'   column and the row;
#' - missing values (`NA`, and `NaN` in numbers): `na`.
#'
#' Columns of other types, such as nested data frames or matrices, are an
#' error. `align` sets a column's alignment by name over these rules.
#'
#' @inheritParams add_paragraph
#' @param data A data frame.
#' @param style `NULL` for the document's default table style, the name of
#'   a table style the document has, or a definition from [table_style()]
#'   or [typst_table_style()].
#' @param caption The caption text after "Table 1: ", above the table, as a
#'   string or pieces of text, or `NULL`.
#' @param label A label for cross-references with [ref()]; needs a caption.
#' @param digits Decimals for numbers, one value or one per column by name;
#'   `NULL` for the decimals each column needs.
#' @param na The text of missing values.
#' @param decimal_mark,big_mark The decimal and thousands marks.
#' @param align Alignments by column name: `"left"`, `"center"`, `"right"`
#'   or `"decimal"`.
#' @param widths Relative column widths, one per column; `NULL` for equal
#'   columns. The table spans the text width either way.
#' @param header `FALSE` leaves out the header row.
#' @param first_column `TRUE` gives the first column the style's
#'   first-column look.
#' @export
#' @examples
#' doc <- open_docx(system.file("examples", "report-template.docx", package = "tabellion"))
#' counts <- data.frame(Site = c("North", "East"), Visits = c(12L, 9L), Pairs = c(41.5, 33))
#' add_table(doc, counts, caption = "Breeding pairs by site", label = "tab-sites",
#'           at = "results")
#' green <- table_style("Field Green", header = list(fill = "385723", color = "FFFFFF",
#'                      bold = TRUE), band_fill = "E2EFDA", numbers = "decimal")
#' add_table(doc, counts, style = green, digits = 1)
add_table <- function(doc, data, style = NULL, at = end(), caption = NULL, label = NULL,
                      digits = NULL, na = "", decimal_mark = ".", big_mark = "",
                      align = NULL, widths = NULL, header = TRUE, first_column = FALSE,
                      author = NULL, date = NULL) {
  check_doc(doc)
  check(is.data.frame(data), "data is a data frame")
  check(ncol(data) > 0L, "data has at least one column")
  check(is_string(na), "na is one string")
  check(is_string(decimal_mark) && is_string(big_mark), "decimal_mark and big_mark are strings")
  check(isTRUE(header) || isFALSE(header), "header is TRUE or FALSE")
  check(isTRUE(first_column) || isFALSE(first_column), "first_column is TRUE or FALSE")
  names <- names(data)
  if (is.null(names)) names <- rep("", ncol(data))
  names[is.na(names)] <- ""
  names <- enc2utf8(names)
  bad <- which(Encoding(names) == "bytes" | !validUTF8(names))
  check(length(bad) == 0L,
        sprintf("the name of column %d is not UTF-8 text; convert it with iconv() first", bad[1]))
  def <- NULL
  numbers <- "right"
  if (inherits(style, "tabellion_table_style")) {
    def <- unclass(style)
    if (identical(def$numbers, "decimal")) numbers <- "decimal"
    style <- NULL
  } else if (!is.null(style)) {
    check(is_string(style), "style is a table style's name or a definition from table_style()")
  }
  columns <- vector("list", ncol(data))
  aligns <- character(ncol(data))
  for (i in seq_along(data)) {
    name <- if (nzchar(names[i])) names[i] else paste("column", i)
    d <- column_digits(digits, names[i], i)
    cell <- column_text(data[[i]], name, d, na, decimal_mark, big_mark)
    columns[[i]] <- cell$text
    aligns[i] <- if (cell$kind == "number") numbers else cell$kind
  }
  if (!is.null(align)) {
    check(is.character(align) && !is.null(names(align)) && all(names(align) %in% names),
          "align is a named character vector of alignments by column name")
    check(all(align %in% c("left", "center", "right", "decimal")),
          "an alignment is left, center, right or decimal")
    aligns[match(names(align), names)] <- unname(align)
  }
  if (!is.null(widths)) {
    check(is.numeric(widths) && length(widths) == ncol(data) && all(widths > 0),
          "widths are positive numbers, one per column")
  }
  if (!is.null(label)) check(!is.null(caption), "a label needs a caption, which numbers the table")
  spec <- list(
    style = style, style_def = def,
    caption = if (is.null(caption)) NULL else inlines_json(caption),
    label = label, header = header, first_column = first_column,
    widths = if (is.null(widths)) NULL else as.list(as.numeric(widths))
  )
  at <- as_place(at)
  engine("doc_add_table", doc$handle, names, columns, aligns, to_json(spec), at$position,
         at$locator, revision_author(author), revision_date(date))
  invisible(doc)
}

column_digits <- function(digits, name, i, call = sys.call(-1)) {
  if (is.null(digits)) return(NULL)
  check(is.numeric(digits) && all(digits >= 0), "digits are numbers of decimals", call = call)
  if (!is.null(names(digits))) {
    if (name %in% names(digits)) return(digits[[name]])
    return(NULL)
  }
  if (length(digits) == 1L) return(digits)
  abort("invalid", "digits is one number or numbers by column name", call = call)
}

# One column as text, with the kind of alignment its type takes. Classes
# are tried before storage types: a POSIXlt vector is a list, and a
# difftime or an hms vector is a double.
column_text <- function(x, name, digits, na, decimal_mark, big_mark, call = sys.call(-1)) {
  if (is.data.frame(x) || is.matrix(x)) {
    abort("invalid", sprintf("the column %s holds a %s, which has no cell form", name,
                             if (is.data.frame(x)) "data frame" else "matrix"), call = call)
  }
  if (inherits(x, "AsIs")) class(x) <- setdiff(class(x), "AsIs")
  if (inherits(x, "POSIXlt")) x <- as.POSIXct(x)
  if (is.list(x) && !is.object(x)) return(list_column(x, name, digits, na, decimal_mark,
                                                      big_mark, call))
  missing <- is.na(x)
  number <- function(v) {
    finite <- is.finite(v)
    text <- character(length(v))
    if (any(finite)) {
      text[finite] <- if (is.null(digits)) {
        format(v[finite], trim = TRUE, scientific = FALSE, decimal.mark = decimal_mark,
               big.mark = big_mark)
      } else {
        formatC(v[finite], format = "f", digits = digits, decimal.mark = decimal_mark,
                big.mark = big_mark)
      }
    }
    text[is.infinite(v)] <- ifelse(v[is.infinite(v)] > 0, "\u221e", "\u2212\u221e")
    text
  }
  if (is.factor(x)) {
    text <- utf8_text(as.character(x), name, call)
    kind <- "left"
  } else if (inherits(x, "Date")) {
    text <- format(x, "%Y-%m-%d")
    kind <- "left"
  } else if (inherits(x, "POSIXct")) {
    text <- date_time_text(x)
    kind <- "left"
  } else if (inherits(x, "hms")) {
    text <- clock_text(as.numeric(unclass(x)))
    kind <- "right"
  } else if (inherits(x, "difftime")) {
    text <- paste(number(as.numeric(x)), units(x))
    kind <- "number"
  } else if (is.object(x) && is.numeric(unclass(x))) {
    # A classed number, such as integer64: its own format method.
    text <- format(x, trim = TRUE, scientific = FALSE)
    if (length(text) != length(x)) {
      abort("invalid", sprintf("the column %s is of class %s, whose format() gives %d values for %d",
                               name, class(x)[1], length(text), length(x)), call = call)
    }
    kind <- "number"
  } else if (is.logical(x)) {
    text <- ifelse(x, "TRUE", "FALSE")
    kind <- "center"
  } else if (is.integer(x)) {
    text <- formatC(x, format = "d", big.mark = big_mark, decimal.mark = decimal_mark)
    # Whole numbers have no decimal mark: aligned right, they line up in
    # every Word, and a thousands mark is not taken for a decimal one.
    kind <- "right"
  } else if (is.double(x)) {
    text <- number(x)
    kind <- "number"
  } else if (is.character(x)) {
    text <- utf8_text(x, name, call)
    kind <- "left"
  } else {
    abort("invalid", sprintf("the column %s is of class %s, which has no cell form", name,
                             class(x)[1]), call = call)
  }
  text[missing] <- na
  list(text = unname(as.character(text)), kind = kind)
}

# A list column: each cell one value or none.
list_column <- function(x, name, digits, na, decimal_mark, big_mark, call) {
  text <- character(length(x))
  kinds <- character(length(x))
  for (j in seq_along(x)) {
    v <- x[[j]]
    if (inherits(v, "POSIXlt")) v <- as.POSIXct(v)
    if (is.null(v) || length(v) == 0L) {
      text[j] <- na
      next
    }
    if (!is.atomic(v) || length(v) != 1L) {
      abort("invalid", sprintf(
        "row %d of the column %s holds %d values; a cell holds one", j, name, length(v)
      ), call = call)
    }
    one <- column_text(v, name, digits, na, decimal_mark, big_mark, call)
    text[j] <- one$text
    kinds[j] <- one$kind
  }
  kinds <- unique(kinds[nzchar(kinds)])
  # Whole and other numbers together align as numbers.
  if (length(kinds) > 1L && all(kinds %in% c("number", "right"))) kinds <- "number"
  list(text = text, kind = if (length(kinds) == 1L) kinds else "left")
}

# Date-times in the column's own time zone, with seconds when any has
# them and the zone's abbreviation when the column names a zone.
date_time_text <- function(x) {
  zone <- attr(x, "tzone")
  zone <- if (is.null(zone)) "" else zone[[1]]
  seconds <- as.numeric(unclass(x)) %% 60
  form <- if (any(seconds[!is.na(seconds)] != 0)) "%Y-%m-%d %H:%M:%S" else "%Y-%m-%d %H:%M"
  if (nzchar(zone)) form <- paste(form, "%Z")
  format(x, form, tz = zone, usetz = FALSE)
}

# Seconds as a clock time, h:mm:ss, negative with a minus sign.
clock_text <- function(secs) {
  sign <- ifelse(!is.na(secs) & secs < 0, "\u2212", "")
  a <- abs(secs)
  whole <- floor(a)
  frac <- a - whole
  text <- sprintf("%s%02d:%02d:%02d", sign, whole %/% 3600, (whole %% 3600) %/% 60, whole %% 60)
  has_frac <- !is.na(frac) & frac > 0
  text[has_frac] <- paste0(text[has_frac], sub("^0", "", sprintf("%.6f", frac[has_frac])))
  text[has_frac] <- sub("0+$", "", text[has_frac])
  text
}

# Text as UTF-8: marked encodings are converted; bytes that are not
# UTF-8 are an error that names the column and the row.
utf8_text <- function(x, name, call = sys.call(-1)) {
  x <- enc2utf8(x)
  bad <- which(!is.na(x) & (Encoding(x) == "bytes" | !validUTF8(x)))
  if (length(bad) > 0L) {
    abort("invalid", sprintf(
      "row %d of the column %s is not UTF-8 text; convert it with iconv() first",
      bad[1], name
    ), call = call)
  }
  x
}

#' Define a table style in R
#'
#' A definition that [add_table()] writes into the document as a real Word
#' table style, which Word lists in its table design gallery. The same
#' definition gives the same style whether it comes from R, from Typst
#' through [typst_table_style()] or from the content model's JSON form. A
#' document that already has a style of this name keeps its own, which is
#' used and not changed. Names compare as Word compares them: without
#' regard to letter case and without the spaces around them, so
#' `"compact data "` is the style `"Compact Data"`; spaces inside a name
#' count.
#'
#' Colours are six hexadecimal digits, with or without `#`.
#'
#' @param name The name Word shows.
#' @param font,size The font and size in points of the table's text.
#' @param header,first_column The look of the header row and of the first
#'   column: a list of `fill`, `color`, `bold` and `border` (a [rule()]).
#' @param band_fill The fill of every other body row, from the first.
#' @param top,bottom,left,right,inside_h,inside_v The table's borders, made
#'   by [rule()].
#' @param padding The space between a cell's border and its text in
#'   points: one number, or four for top, right, bottom and left.
#' @param numbers How columns of numbers align: `"right"` or `"decimal"`,
#'   on the decimal mark.
#' @return A `tabellion_table_style`.
#' @export
#' @examples
#' table_style("Field Green",
#'   header = list(fill = "#385723", color = "#FFFFFF", bold = TRUE),
#'   band_fill = "#E2EFDA", top = rule(1, "385723"), bottom = rule(1, "385723"),
#'   inside_h = rule(0.25, "A9D08E"), numbers = "decimal")
table_style <- function(name, font = NULL, size = NULL, header = NULL, band_fill = NULL,
                        first_column = NULL, top = NULL, bottom = NULL, left = NULL,
                        right = NULL, inside_h = NULL, inside_v = NULL, padding = NULL,
                        numbers = c("right", "decimal")) {
  check(is_string(name) && nzchar(trimws(name)), "a table style needs a name")
  numbers <- match.arg(numbers)
  colour <- function(x, what) {
    if (is.null(x)) return(NULL)
    check(is_string(x) && grepl("^#?[0-9A-Fa-f]{6}$", x),
          sprintf("%s is a colour of six hexadecimal digits, such as \"385723\"", what))
    toupper(sub("^#", "", x))
  }
  borders <- list(top = top, bottom = bottom, left = left, right = right,
                  inside_h = inside_h, inside_v = inside_v)
  for (b in names(borders)) {
    if (!is.null(borders[[b]])) check(inherits(borders[[b]], "tabellion_rule"),
                                      sprintf("%s is a line made by rule()", b))
  }
  borders <- lapply(Filter(Negate(is.null), borders), unclass)
  look <- function(x, what) {
    if (is.null(x)) return(NULL)
    check(is.list(x) && all(names(x) %in% c("fill", "color", "bold", "border")),
          sprintf("%s is a list of fill, color, bold and border", what))
    out <- list()
    if (!is.null(x$fill)) out$fill <- colour(x$fill, paste0(what, "$fill"))
    if (!is.null(x$color)) out$color <- colour(x$color, paste0(what, "$color"))
    if (isTRUE(x$bold)) out$bold <- TRUE
    if (!is.null(x$border)) {
      check(inherits(x$border, "tabellion_rule"), sprintf("%s$border is made by rule()", what))
      out$border <- unclass(x$border)
    }
    out
  }
  def <- list(name = name)
  if (!is.null(font)) {
    check(is_string(font), "font is a font name")
    def$font <- font
  }
  if (!is.null(size)) {
    check(is.numeric(size) && length(size) == 1L && size > 0, "size is a size in points")
    def$size <- size
  }
  if (length(borders)) def$borders <- borders
  if (!is.null(padding)) {
    check(is.numeric(padding) && length(padding) %in% c(1L, 4L) && all(padding >= 0),
          "padding is one number or four, in points")
    p <- rep_len(padding, 4L)
    def$padding <- list(top = p[1], right = p[2], bottom = p[3], left = p[4])
  }
  def$header <- look(header, "header")
  def$band_fill <- colour(band_fill, "band_fill")
  def$first_column <- look(first_column, "first_column")
  if (numbers == "decimal") def$numbers <- "decimal"
  structure(Filter(Negate(is.null), def), class = "tabellion_table_style")
}

#' A line for a table style
#'
#' @param width The width in points, 0.25 to 6.
#' @param color The colour, six hexadecimal digits.
#' @param style `"single"`, `"double"`, `"dashed"`, `"dotted"` or `"none"`.
#' @return A `tabellion_rule`.
#' @export
#' @examples
#' rule(1, "385723")
rule <- function(width = 0.5, color = "000000", style = "single") {
  check(is.numeric(width) && length(width) == 1L && width >= 0.25 && width <= 6,
        "width is 0.25 to 6 points")
  check(is_string(color) && grepl("^#?[0-9A-Fa-f]{6}$", color),
        "color is six hexadecimal digits")
  check(is_string(style) && style %in% c("single", "double", "dashed", "dotted", "none"),
        "style is single, double, dashed, dotted or none")
  out <- list(width = width, color = toupper(sub("^#", "", color)))
  if (style != "single") out$style <- style
  structure(out, class = "tabellion_rule")
}

#' @export
print.tabellion_table_style <- function(x, ...) {
  cat(sprintf("<table style %s>\n", x$name))
  invisible(x)
}

#' Read a table style defined in Typst
#'
#' Reads the dictionary bound to `name` in Typst source: one made by
#' `table-style` of the `tabellion` Typst package, or a dictionary with the
#' same keys. Typst documents use the same definition with `styled-table`,
#' so a table looks the same in the Typst output and in Word.
#'
#' ```typst
#' #import "@local/tabellion:0.1.0": table-style
#' #let compact = table-style(name: "Compact Data", font-size: 9pt,
#'   header: (fill: rgb("#7f6000"), color: white, bold: true),
#'   band-fill: rgb("#fff2cc"), numbers: "decimal")
#' ```
#'
#' The source is evaluated in the R session, under the same bounds as in
#' [add_typst()] (see "What bounds an evaluation" there): it reads files
#' only under the file's directory and imports no package but the built-in
#' one. Time and memory are not bounded here.
#'
#' @param source A `.typ` file, or Typst source as text.
#' @param name The name the dictionary is bound to.
#' @return A `tabellion_table_style`, as [table_style()] makes.
#' @export
#' @examples
#' styles <- system.file("examples", "styles.typ", package = "tabellion")
#' typst_table_style(styles, "compact")
typst_table_style <- function(source, name) {
  check(is.character(source) && length(source) >= 1L, "source is a .typ file or Typst source")
  check(is_string(name), "name is the name the style is bound to")
  file <- typst_source_file(source)
  text <- if (is.null(file)) paste(source, collapse = "\n") else ""
  def <- engine("typst_style", text, file, name)
  def <- from_json(def)
  structure(def, class = "tabellion_table_style")
}

#' Change cells of an existing table
#'
#' Gives the table that a label or a block id names new cell values, cell
#' by cell: only the cells whose text differs change, so the rest keep
#' their formatting and their bytes, and with an author each change is a
#' tracked change. The data cover the whole grid, the header row first
#' when `header` is `TRUE`.
#'
#' @inheritParams add_paragraph
#' @param target The table's caption label, or its block id (`"t:..."`).
#' @param data A data frame with the table's shape. Missing values leave a
#'   cell as it is.
#' @param header `TRUE` when the table's first row holds the column names.
#' @inheritParams add_table
#' @return `doc`, invisibly. A warning lists the cells that could not be
#'   changed: those that are not one paragraph of plain text.
#' @export
#' @examples
#' doc <- open_docx(system.file("examples", "report-template.docx", package = "tabellion"))
#' counts <- data.frame(Site = c("North", "East"), Pairs = c(41.5, 33))
#' add_table(doc, counts, caption = "Pairs", label = "tab-pairs")
#' counts$Pairs[2] <- 35
#' set_cells(doc, "tab-pairs", counts, digits = 1, author = "A. Lark")
set_cells <- function(doc, target, data, header = TRUE, digits = NULL, na = NA_character_,
                      author = NULL, date = NULL) {
  check_doc(doc)
  check(is_string(target), "target is a label or a block id")
  check(is.data.frame(data), "data is a data frame")
  locator <- if (grepl("^(t:|p:|#)", target)) target else paste0("label:", target)
  cols <- lapply(seq_along(data), function(i) {
    column_text(data[[i]], names(data)[i], column_digits(digits, names(data)[i], i),
                NA_character_, ".", "")$text
  })
  rows <- lapply(seq_len(nrow(data)), function(r) lapply(cols, function(c) c[[r]]))
  if (header) rows <- c(list(as.list(names(data))), rows)
  rows <- lapply(rows, function(r) lapply(r, function(v) if (is.na(v)) NULL else v))
  report <- engine("doc_set_cells", doc$handle, locator, to_json(rows),
                   revision_author(author), revision_date(date))
  report <- from_json(report)
  if (length(report$left)) {
    warning(structure(class = c("tabellion_warning", "warning", "condition"), list(
      message = paste0("cells left as they were: ", paste(unlist(report$left), collapse = "; ")),
      call = sys.call()
    )))
  }
  invisible(doc)
}
