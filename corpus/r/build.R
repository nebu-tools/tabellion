# Writes the documents of corpus/r from R, with the installed package:
#
#   Rscript corpus/r/build.R
#
# Each is written from the sample template, with invented authors and
# fixed dates, so the same run gives the same bytes. tools/word/written.sh
# has Word read them (TABELLION_WRITTEN_DIR=corpus/r) and stores what Word
# reports next to each; crates/nebu-docx/tests/r_written.rs compares that
# with what was written, and the R tests check that the package still
# writes these bytes.
library(tabellion)

args <- commandArgs(trailingOnly = TRUE)
out_dir <- if (length(args)) args[1] else file.path("corpus", "r")
template <- system.file("examples", "report-template.docx", package = "tabellion")
examples <- system.file("examples", package = "tabellion")

counts <- data.frame(
  Site = c("North", "East", "South", "West"),
  Visits = c(12L, 9L, 14L, 7L),
  Pairs = c(41.5, 33.0, 52.5, 28.25),
  Change = c(0.231, -0.021, 0.118, 0.04)
)

write <- function(name, build) {
  doc <- open_docx(template)
  build(doc)
  save_docx(doc, file.path(out_dir, paste0(name, ".docx")))
}

# A table style of the template, by the name Word shows.
write("template-style", function(doc) {
  fill_fields(doc, author = "Wren Ashby", date = "30 June 2026")
  add_table(doc, counts, style = "Report Table", digits = c(Pairs = 1, Change = 3),
            caption = "Breeding pairs by site", label = "tab-pairs", at = "results")
  add_paragraph(doc, "The counts are in ", ref("tab-pairs"), ".", at = after(label = "tab-pairs"))
})

# A table style defined in R, with numbers on the decimal mark.
write("r-style", function(doc) {
  green <- table_style("Field Green",
    header = list(fill = "385723", color = "FFFFFF", bold = TRUE),
    band_fill = "E2EFDA", top = rule(1, "385723"), bottom = rule(1, "385723"),
    inside_h = rule(0.25, "A9D08E"), numbers = "decimal")
  add_table(doc, counts, style = green, digits = c(Pairs = 2, Change = 3),
            caption = "Breeding pairs by site", label = "tab-pairs", at = "results")
  add_paragraph(doc, "See ", ref("tab-pairs"), ".", at = after(label = "tab-pairs"))
})

# A table style defined in Typst, through add_table and through Typst.
write("typst-style", function(doc) {
  compact <- typst_table_style(file.path(examples, "styles.typ"), "compact")
  add_table(doc, counts, style = compact, digits = c(Pairs = 2, Change = 3),
            caption = "Pairs, from R", label = "tab-r", at = "results")
  dir <- tempfile()
  dir.create(dir)
  file.copy(file.path(examples, "styles.typ"), dir)
  writeLines(c(
    "#import \"styles.typ\": compact, styled-table",
    "#figure(styled-table(compact, columns: 3, table.header[Site][Visits][Pairs],",
    "  [North], [12], [41.50], [East], [9], [33.00]), caption: [Pairs, from Typst]) <tab-typst>",
    "",
    "@tab-r and @tab-typst show the counts in one style."
  ), file.path(dir, "part.typ"))
  add_typst(doc, typst_file(file.path(dir, "part.typ")), at = after(label = "tab-r"))
})

# Typst content: headings, lists, a table and a picture as figures with
# captions, cross-references, a footnote, a link and equations.
write("typst", function(doc) {
  dir <- tempfile()
  dir.create(dir)
  file.copy(file.path(examples, "wren.png"), dir)
  best <- counts$Site[which.max(counts$Pairs)]
  writeLines(c(
    "#show heading.where(level: 2): set text(fill: rgb(\"#385723\"))",
    "= Counts by site <sec-counts>",
    sprintf("The most pairs were counted at *%s* (%s pairs).#footnote[Counted from song between 05:00 and 08:00.]",
            best, format(max(counts$Pairs))),
    "",
    "== Transects",
    "",
    "+ Walk the transect at dawn",
    "  - slowly",
    "  - stopping every 100 m",
    "+ Count singing males as pairs",
    "",
    "#figure(table(columns: 3, align: (left, right, right),",
    "  table.header[Site][Visits][Pairs],",
    paste0("  ", paste(sprintf("[%s], [%d], [%.1f]", counts$Site, counts$Visits, counts$Pairs), collapse = ", "), "),"),
    "  caption: [Breeding pairs by site]) <tab-sites>",
    "",
    "#figure(image(\"wren.png\", width: 4cm, alt: \"A wren on a branch\"), caption: [A wren at the north site]) <fig-wren>",
    "",
    "The mean count over $n$ sites is",
    "",
    "$ overline(x) = 1/n sum_(i=1)^n x_i $ <eq-mean>",
    "",
    "and its spread is $sigma = sqrt(1/(n-1) sum (x_i - overline(x))^2)$.",
    "@tab-sites gives the counts, @fig-wren shows a wren, @eq-mean the mean,",
    "and @sec-counts the context. The method is at https://example.org/survey."
  ), file.path(dir, "part.typ"))
  add_typst(doc, typst_file(file.path(dir, "part.typ")), at = "results")
})

# Tracked changes of every kind by two invented authors.
write("tracked", function(doc) {
  wren <- list(author = "Wren Ashby", date = "2026-06-30 09:00")
  pip <- list(author = "Pip Tanager", date = "2026-07-01 10:30")
  by <- function(who, f, ...) do.call(f, c(list(doc, ...), who))
  by(wren, add_heading, "Counts by site", level = 2, label = "sec-counts", at = "results")
  by(wren, add_paragraph, "Pairs were counted at four sites.", footnote("Counted at dawn."),
     at = after(heading = "Counts by site"))
  by(wren, add_list, c("Walk the transect", "Count males"), ordered = TRUE,
     at = before(heading = "Methods"))
  by(wren, add_table, counts[, c("Site", "Pairs")], caption = "Breeding pairs", label = "tab-pairs",
     digits = 1, at = before(heading = "Methods"))
  by(wren, add_image, file.path(examples, "wren.png"), caption = "A wren", label = "fig-wren",
     width = 4, at = before(heading = "Methods"))
  by(wren, add_typst, "$ overline(x) = 1/n sum_(i=1)^n x_i $ <eq-mean>\n\n@tab-pairs, @fig-wren and @eq-mean.",
     at = before(heading = "Methods"))
  add_table(doc, counts[, c("Site", "Visits")], caption = "Visits", label = "tab-visits",
            at = before(heading = "Methods"))
  by(pip, add_paragraph, "A new summary of the counts.", at = replacing(bookmark = "summary"))
  by(pip, replace_text, "counting method", "counting protocol")
  changed <- counts[, c("Site", "Visits")]
  changed$Visits[2] <- 10L
  by(pip, set_cells, "tab-visits", changed)
})

# Numbers on the decimal mark: negative numbers, missing values,
# thousands marks and very long numbers, with "." and with "," as the
# decimal mark. tools/word/decimal.sh measures in Word where each
# number's decimal mark stands.
write("decimal", function(doc) {
  style <- table_style("Decimal Check", numbers = "decimal",
                       header = list(bold = TRUE), bottom = rule(0.5, "000000"))
  numbers <- data.frame(
    Signs = c(-1.5, 22.25, -1500.125, NA, 0),
    Thousands = c(1234567.5, -2.25, NA, 1e6, 0.125),
    Long = c(123456789012345.5, 1.25, -98765432109.125, 0, NA),
    Whole = c(12L, -3L, NA, 123456L, 0L)
  )
  # Cells of a list column are formatted one by one, so their decimals
  # differ: this column gets the decimal tab stop.
  numbers$Mixed <- list(1.5, 22.25, -1500.125, NULL, 0)
  add_table(doc, numbers, style = style, big_mark = ",", na = "–",
            caption = "Decimal marks", label = "tab-decimal")
  add_table(doc, numbers, style = style, decimal_mark = ",", big_mark = ".",
            na = "–", caption = "Decimal commas", label = "tab-decimal-comma")
})
