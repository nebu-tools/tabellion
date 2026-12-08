test_that("Typst becomes Word content in the template's styles", {
  doc <- open_docx(template())
  best <- "South"
  add_typst(doc, c(
    "= Results by site <sec-results>",
    sprintf("The most pairs were at *%s*.#footnote[Counted from song.]", best),
    "",
    "#figure(table(columns: 2, table.header[Site][Pairs], [North], [41.5], [South], [52.5]),",
    "  caption: [Pairs by site]) <tab-typst>",
    "",
    "$ overline(x) = 1/n sum_(i=1)^n x_i $ <eq-mean>",
    "",
    "See @tab-typst, @eq-mean and @sec-results; more at https://example.org.",
    "",
    "- one",
    "- two"
  ), at = before(heading = "Methods"))
  text <- docx_text(doc)
  expect_true("Table 1: Pairs by site" %in% text)
  expect_true("See Table 1, Equation (1) and Results by site; more at https://example.org." %in% text)
  blocks <- docx_blocks(doc)
  expect_equal(blocks$style_name[blocks$text == "Results by site"], "Heading 1")
  out <- saved(doc)
  xml <- part_xml(out)
  expect_match(xml, "<m:oMath>")
  expect_match(xml, "w:footnoteReference")
  expect_match(xml, "SEQ Table")
})

test_that("Typst files read pictures and imports next to them", {
  dir <- tempfile()
  dir.create(dir)
  file.copy(wren(), file.path(dir, "wren.png"))
  file.copy(styles_typ(), file.path(dir, "styles.typ"))
  writeLines(c(
    "#import \"styles.typ\": compact, styled-table",
    "#figure(image(\"wren.png\", width: 3cm), caption: [A wren]) <fig-wren>",
    "",
    "#figure(styled-table(compact, columns: 2, table.header[Site][Pairs], [North], [41.5]),",
    "  caption: [Pairs]) <tab-pairs>"
  ), file.path(dir, "part.typ"))
  doc <- open_docx(template())
  add_typst(doc, typst_file(file.path(dir, "part.typ")))
  expect_equal(nrow(docx_images(doc)), 1L)
  expect_match(part_xml(saved(doc)), "w:tblStyle w:val=\"CompactData\"")
})

test_that("Typst without a Word form names the construct and the place", {
  doc <- open_docx(template())
  err <- tryCatch(add_typst(doc, c("Fine.", "", "#grid(columns: 2)[a][b]")), error = identity)
  expect_s3_class(err, "tabellion_error_typst_unsupported")
  expect_match(conditionMessage(err), "line 3, column 2: `grid` has no Word form")
  expect_error(add_typst(doc, "#let x = "), class = "tabellion_error_typst")
  expect_warning(add_typst(doc, c("One.", "", "#v(1em)", "", "Two.")), class = "tabellion_warning")
  expect_equal(sum(docx_text(doc) %in% c("One.", "Two.")), 2L)
  expect_equal(typst_escape("a *b* #c"), "a \\*b\\* \\#c")
})

test_that("a Typst evaluation reads only under its root", {
  skip_on_os("windows")
  root <- tempfile("root")
  outside <- tempfile("outside")
  dir.create(root)
  dir.create(outside)
  writeLines("outside text", file.path(outside, "secret.txt"))
  file.symlink(file.path(outside, "secret.txt"), file.path(root, "leak.txt"))
  doc <- open_docx(template())
  err <- expect_error(add_typst(doc, "#read(\"leak.txt\")", dir = root),
                      class = "tabellion_error_typst")
  expect_match(conditionMessage(err), "leak.txt leads outside")
  expect_no_match(conditionMessage(err), "outside text")
  expect_error(add_typst(doc, "#import \"@preview/example:0.1.0\": x", dir = root),
               "give a package directory", class = "tabellion_error_typst")
})

test_that("the content a Typst source makes is counted while it maps", {
  doc <- open_docx(template())
  # Typst's own limits stop deep recursion.
  expect_error(add_typst(doc, c("#let f(n) = if n == 0 { 0 } else { f(n - 1) + 1 }",
                                "#f(100000)")),
               "maximum function call depth", class = "tabellion_error_typst")
})

test_that("timeout and max_memory run the evaluation in a child process", {
  skip_on_cran()
  doc <- open_docx(template())
  add_typst(doc, "= From a child\n\nText *here*.", timeout = 60, max_memory = 2000)
  expect_true("From a child" %in% docx_blocks(doc)$text)
  # Errors come back with their kind and place.
  expect_error(add_typst(doc, "Fine.\n\n#grid()", timeout = 60), "line 3, column 2",
               class = "tabellion_error_typst_unsupported")
  # A million cells takes Typst seconds.
  million <- "#table(columns: 1000, ..range(1000000).map(str))"
  t0 <- Sys.time()
  expect_error(add_typst(doc, million, timeout = 1), "ran longer than 1 s",
               class = "tabellion_error_limit")
  expect_lt(as.numeric(difftime(Sys.time(), t0, units = "secs")), 30)
  expect_error(add_typst(doc, "#let a = range(5000000).map(i => str(i))\n#a.len()",
                         max_memory = 50),
               "more than 50 MB", class = "tabellion_error_limit")
  expect_error(add_typst(doc, "x", timeout = -1), class = "tabellion_error_invalid")
})
