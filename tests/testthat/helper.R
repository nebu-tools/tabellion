template <- function() system.file("examples", "report-template.docx", package = "tabellion")
wren <- function() system.file("examples", "wren.png", package = "tabellion")
styles_typ <- function() system.file("examples", "styles.typ", package = "tabellion")

counts <- function() {
  data.frame(
    Site = c("North", "East", "South", "West"),
    Visits = c(12L, 9L, 14L, 7L),
    Pairs = c(41.5, 33.0, 52.5, 28.25),
    Surveyed = as.Date(c("2026-05-02", "2026-05-03", "2026-05-09", NA)),
    stringsAsFactors = FALSE
  )
}

# Saves, checks that the file reopens and that saving it unchanged gives
# the same bytes; returns the path.
saved <- function(doc) {
  out <- tempfile(fileext = ".docx")
  save_docx(doc, out)
  again <- tempfile(fileext = ".docx")
  save_docx(open_docx(out), again)
  testthat::expect_identical(readBin(out, "raw", file.size(out)), readBin(again, "raw", file.size(again)))
  # The Rust tests check every document the R tests write against the
  # ECMA-376 schemas when TABELLION_R_OUT names a directory.
  keep <- Sys.getenv("TABELLION_R_OUT")
  if (nzchar(keep)) {
    dir.create(keep, showWarnings = FALSE, recursive = TRUE)
    file.copy(out, file.path(keep, basename(out)))
  }
  out
}

# The XML of one part of a saved document.
part_xml <- function(path, part = "word/document.xml") {
  dir <- tempfile()
  utils::unzip(path, files = part, exdir = dir)
  paste(readLines(file.path(dir, part), warn = FALSE, encoding = "UTF-8"), collapse = "\n")
}
