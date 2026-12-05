test_that("column types follow their rules", {
  doc <- open_docx(template())
  df <- counts()
  df$Kind <- factor(c("wet", "dry", "wet", "dry"))
  df$Seen <- c(TRUE, FALSE, NA, TRUE)
  df$Notes <- I(list("first", NULL, 3L, "late"))
  add_table(doc, df, digits = c(Pairs = 1), na = "–")
  t <- docx_tables(doc, convert = FALSE)[[1]]
  expect_named(t, names(df))
  expect_equal(t$Pairs, c("41.5", "33.0", "52.5", "28.2"))
  expect_equal(t$Visits, c("12", "9", "14", "7"))
  expect_equal(t$Surveyed, c("2026-05-02", "2026-05-03", "2026-05-09", "–"))
  expect_equal(t$Kind, c("wet", "dry", "wet", "dry"))
  expect_equal(t$Seen, c("TRUE", "FALSE", "–", "TRUE"))
  expect_equal(t$Notes, c("first", "–", "3", "late"))
  nested <- data.frame(Site = "North")
  nested$Extra <- data.frame(a = 1)
  expect_error(add_table(doc, nested), "Extra", class = "tabellion_error_invalid")
  long <- data.frame(Site = "North")
  long$Counts <- list(1:3)
  expect_error(add_table(doc, long), "row 1 of the column Counts holds 3 values",
               class = "tabellion_error_invalid")
})

test_that("numbers without digits share their decimals and marks", {
  doc <- open_docx(template())
  add_table(doc, data.frame(x = c(1, 22.25, 1500)), big_mark = ",", decimal_mark = ".")
  expect_equal(docx_tables(doc, convert = FALSE)[[1]]$x, c("1.00", "22.25", "1,500.00"))
})

test_that("tables read back with their types", {
  doc <- open_docx(template())
  add_table(doc, counts(), caption = "Counts", label = "tab-counts")
  back <- docx_tables(open_docx(saved(doc)))[[1]]
  expect_type(back$Site, "character")
  expect_type(back$Visits, "integer")
  expect_type(back$Pairs, "double")
  expect_s3_class(back$Surveyed, "Date")
  expect_equal(back$Pairs, counts()$Pairs)
  expect_true(is.na(back$Surveyed[4]))
  expect_match(attr(back, "id"), "^(t:|#)")
})

test_that("one style definition gives the same style from R and from Typst", {
  r_style <- table_style("Compact Data", size = 9,
    header = list(fill = "7F6000", color = "FFFFFF", bold = TRUE),
    band_fill = "FFF2CC", top = rule(1.5, "7F6000"), bottom = rule(1.5, "7F6000"),
    numbers = "decimal")
  typ_style <- typst_table_style(styles_typ(), "compact")
  expect_identical(unclass(typ_style), unclass(r_style))
  styles_of <- function(style) {
    doc <- open_docx(template())
    add_table(doc, counts(), style = style, caption = "Counts", label = "tab-counts")
    out <- saved(doc)
    list(styles = part_xml(out, "word/styles.xml"), body = part_xml(out))
  }
  a <- styles_of(r_style)
  b <- styles_of(typ_style)
  expect_identical(a$styles, b$styles)
  expect_match(a$styles, "w:styleId=\"CompactData\"")
  expect_match(a$body, "w:tblStyle w:val=\"CompactData\"")
  # Columns with as many decimals in every row align right, which lines
  # the marks up in every Word whatever its decimal symbol.
  expect_match(a$body, "w:jc w:val=\"right\"")
  expect_no_match(a$body, "w:tab w:val=\"decimal\"")
})

test_that("a style the template has is used by the name Word shows", {
  doc <- open_docx(template())
  add_table(doc, counts(), style = "Report Table")
  add_table(doc, counts(), style = "table grid")
  xml <- part_xml(saved(doc))
  expect_match(xml, "w:tblStyle w:val=\"ReportTable\"")
  expect_match(xml, "w:tblStyle w:val=\"TableGrid\"")
  expect_equal(attr(docx_tables(doc)[[1]], "style"), "ReportTable")
})

test_that("an unknown style lists the styles there are", {
  doc <- open_docx(template())
  expect_error(add_table(doc, counts(), style = "Wide Grid"), "Report Table.*Table Grid",
               class = "tabellion_error_invalid")
  expect_length(docx_tables(doc), 0L)
  expect_error(typst_table_style(styles_typ(), "wide"), "compact, field-green",
               class = "tabellion_error_style")
})

test_that("cells change one by one, tracked", {
  doc <- open_docx(template())
  df <- counts()[, c("Site", "Pairs")]
  add_table(doc, df, caption = "Pairs", label = "tab-pairs", digits = 1)
  df$Pairs[2] <- 35
  set_cells(doc, "tab-pairs", df, digits = 1, author = "A. Lark", date = "2026-06-30 09:00")
  revs <- docx_revisions(doc)
  expect_true(all(revs$author == "A. Lark"))
  expect_true(all(revs$date == "2026-06-30T09:00:00Z"))
  expect_equal(docx_tables(doc)[[1]]$Pairs[2], 35)
  expect_equal(docx_tables(doc)[[1]]$Pairs[1], 41.5)
  reject_revisions(doc)
  expect_equal(docx_tables(doc)[[1]]$Pairs[2], 33)
})

test_that("one style gives byte-equal style XML from R, Typst and JSON with merged headers", {
  r_style <- table_style("Compact Data", size = 9,
    header = list(fill = "7F6000", color = "FFFFFF", bold = TRUE),
    band_fill = "FFF2CC", top = rule(1.5, "7F6000"), bottom = rule(1.5, "7F6000"),
    numbers = "decimal")
  styles_xml <- function(fill) {
    doc <- open_docx(template())
    fill(doc)
    part_xml(saved(doc), "word/styles.xml")
  }
  from_r <- styles_xml(function(doc) add_table(doc, counts(), style = r_style))
  # Typst: a header cell over two columns, and banded rows below it.
  from_typst <- styles_xml(function(doc) add_typst(doc, c(
    "#import \"styles.typ\": compact",
    "#import \"@local/tabellion:0.1.0\": styled-table",
    "#styled-table(compact, columns: 3,",
    "  table.header(table.cell(colspan: 2)[Place], [Pairs]),",
    "  [North], [wet], [41.5], [East], [dry], [33.0], [South], [wet], [52.5])"
  ), dir = dirname(styles_typ())))
  # JSON: the same definition and the same table in the content model.
  cell <- function(text, span = 1L) list(
    content = list(list(type = "paragraph", content = list(list(type = "text", text = text)))),
    column_span = span)
  content <- list(
    blocks = list(list(type = "table", style = "Compact Data", header_rows = 1L, rows = list(
      list(cells = list(cell("Place", 2L), cell("Pairs"))),
      list(cells = list(cell("North"), cell("wet"), cell("41.5"))),
      list(cells = list(cell("East"), cell("dry"), cell("33.0")))))),
    table_styles = list(unclass(r_style)))
  from_json <- styles_xml(function(doc) {
    at <- tabellion:::as_place(end())
    tabellion:::engine("doc_insert", doc$handle, tabellion:::to_json(content), at$position,
                       at$locator, NULL, NULL, NULL)
  })
  expect_identical(from_typst, from_r)
  expect_identical(from_json, from_r)
  expect_match(from_r, "w:type=\"firstRow\"")
  expect_match(from_r, "w:type=\"band1Horz\"")
})
