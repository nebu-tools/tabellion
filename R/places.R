#' Places for new content
#'
#' Every function that writes content takes an `at` argument for the place.
#' `end()` is the end of the body. `before()`, `after()` and `replacing()`
#' name a block with exactly one of:
#'
#' - `heading`: the heading with this text;
#' - `bookmark`: the block where this bookmark starts;
#' - `block`: a block id as [docx_blocks()] gives it, such as `"p:1A2B3C4D"`
#'   or `"#7"`;
#' - `placeholder`: the paragraph that holds `{{name}}`;
#' - `text`: the one block whose text contains this;
#' - `label`: what a caption label names, the table with its caption or
#'   the picture with its caption, or a labelled heading or equation.
#'
#' `before(label = )` puts the content before the caption and what it
#' captions, `after(label = )` after both, and `replacing(label = )`
#' replaces both. A single string as `at` fills that placeholder:
#' `at = "results"` replaces the paragraph that holds `{{results}}`.
#'
#' @param heading,bookmark,block,placeholder,text,label The block, by one
#'   of these.
#' @return A `tabellion_place`.
#' @name places
#' @examples
#' end()
#' before(heading = "Methods")
#' after(bookmark = "summary")
#' replacing(label = "tab-sites")
NULL

place <- function(position, args, call) {
  given <- Filter(Negate(is.null), args)
  if (length(given) != 1L) {
    abort("invalid", sprintf(
      "%s() names a place with exactly one of heading, bookmark, block, placeholder, text or label",
      position
    ), call = call)
  }
  kind <- names(given)
  value <- given[[1]]
  check(is_string(value) && nzchar(value), sprintf("%s is one string", kind), call = call)
  locator <- if (kind == "block") value else paste0(kind, ":", value)
  structure(list(position = position, locator = locator), class = "tabellion_place")
}

#' @rdname places
#' @export
end <- function() structure(list(position = "end", locator = NULL), class = "tabellion_place")

#' @rdname places
#' @export
before <- function(heading = NULL, bookmark = NULL, block = NULL, placeholder = NULL,
                   text = NULL, label = NULL) {
  place("before", list(heading = heading, bookmark = bookmark, block = block,
                       placeholder = placeholder, text = text, label = label), sys.call())
}

#' @rdname places
#' @export
after <- function(heading = NULL, bookmark = NULL, block = NULL, placeholder = NULL,
                  text = NULL, label = NULL) {
  place("after", list(heading = heading, bookmark = bookmark, block = block,
                      placeholder = placeholder, text = text, label = label), sys.call())
}

#' @rdname places
#' @export
replacing <- function(heading = NULL, bookmark = NULL, block = NULL, placeholder = NULL,
                      text = NULL, label = NULL) {
  place("replace", list(heading = heading, bookmark = bookmark, block = block,
                        placeholder = placeholder, text = text, label = label), sys.call())
}

#' @export
print.tabellion_place <- function(x, ...) {
  cat(if (is.null(x$locator)) "<at the end>\n" else sprintf("<%s %s>\n", x$position, x$locator))
  invisible(x)
}

as_place <- function(at, call = sys.call(-1)) {
  if (is_string(at)) {
    return(structure(list(position = "replace", locator = paste0("placeholder:", at)),
                     class = "tabellion_place"))
  }
  check(inherits(at, "tabellion_place"),
        "at is a place: end(), before(), after(), replacing() or a placeholder name", call = call)
  at
}
