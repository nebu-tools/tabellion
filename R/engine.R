#' @useDynLib tabellion, .registration = TRUE
#' @importFrom jsonlite fromJSON toJSON
NULL

# Calls an entry point of the engine. Each returns list(ok = value) or
# list(error = kind, message = text); the second becomes a condition of
# class tabellion_error_<kind>, so callers can catch one kind of refusal.
engine <- function(name, ..., call = sys.call(-1)) {
  out <- .Call(paste0("wrap__", name), ..., PACKAGE = "tabellion")
  if (!is.null(out$error)) {
    abort(out$error, out$message, call = call)
  }
  out$ok
}

# Signals a tabellion error of one kind.
abort <- function(kind, message, call = sys.call(-1)) {
  cond <- structure(
    class = c(paste0("tabellion_error_", kind), "tabellion_error", "error", "condition"),
    list(message = message, call = call, kind = kind)
  )
  stop(cond)
}

# Checks an argument and refuses it as invalid.
check <- function(ok, message, call = sys.call(-1)) {
  if (!isTRUE(ok)) abort("invalid", message, call = call)
}

is_string <- function(x) is.character(x) && length(x) == 1L && !is.na(x)

# JSON for the engine: scalars unboxed, NULL as null.
to_json <- function(x) {
  as.character(jsonlite::toJSON(x, auto_unbox = TRUE, null = "null", na = "null", digits = NA))
}

from_json <- function(x) jsonlite::fromJSON(x, simplifyVector = FALSE)

# A date in the form Word writes revision dates, in UTC.
revision_date <- function(date, call = sys.call(-1)) {
  if (is.null(date)) return(NULL)
  if (inherits(date, "Date")) date <- as.POSIXct(format(date), tz = "UTC")
  if (is.character(date) && length(date) == 1L) {
    parsed <- as.POSIXct(date, tz = "UTC", tryFormats = c(
      "%Y-%m-%dT%H:%M:%SZ", "%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M", "%Y-%m-%d"
    ), optional = TRUE)
    check(!is.na(parsed), sprintf("%s is not a date", deparse(date)), call = call)
    date <- parsed
  }
  check(inherits(date, "POSIXt") && length(date) == 1L && !is.na(date),
        "date is one date or date-time", call = call)
  format(date, "%Y-%m-%dT%H:%M:%SZ", tz = "UTC")
}

# The author of a tracked change, or NULL for an untracked one.
revision_author <- function(author, call = sys.call(-1)) {
  if (is.null(author)) return(NULL)
  check(is_string(author) && nzchar(trimws(author)),
        "author is the name of the person a tracked change belongs to", call = call)
  author
}
