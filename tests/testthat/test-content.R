test_that("paragraphs, headings, lists and page breaks go where at says", {
  doc <- open_docx(template())
  add_heading(doc, "Counts by site", level = 2, label = "sec-counts", at = "results")
  add_paragraph(doc, "The ", bold("north"), " site held most pairs (see ", ref("sec-counts"),
                ").", footnote("Counted at dawn."), at = after(heading = "Counts by site"))
  add_list(doc, list("Walk the transect", list("slowly", "stopping every 100 m"), "Count males"),
           ordered = TRUE, at = before(heading = "Methods"))
  add_page_break(doc, at = before(heading = "Methods"))
  add_paragraph(doc, "Survey guide: ", link("https://example.org/guide", "the guide"), ".",
                at = end())
  add_paragraph(doc, "Summary replaced.", at = replacing(bookmark = "summary"))
  text <- docx_text(doc)
  expect_true(all(c("Counts by site", "The north site held most pairs (see Counts by site).",
                    "Walk the transect", "slowly", "Count males", "Summary replaced.",
                    "Survey guide: the guide.") %in% text))
  expect_false("The summary goes here." %in% text)
  expect_lt(match("Count males", text), match("Methods", text))
  blocks <- docx_blocks(doc)
  expect_equal(blocks$style_name[blocks$text == "Counts by site"], "Heading 2")
  out <- saved(doc)
  xml <- part_xml(out)
  expect_match(xml, "w:footnoteReference")
  expect_match(xml, "REF _Ref_sec-counts")
  expect_match(xml, "w:br w:type=\"page\"")
  fields <- docx_fields(open_docx(out))
  expect_true(any(grepl("^REF", fields$code)))
})

test_that("pictures and plots become figures with numbered captions", {
  doc <- open_docx(template())
  add_image(doc, wren(), caption = "A wren at the north site", label = "fig-wren",
            alt = "A wren", width = 4)
  add_plot(doc, function() graphics::barplot(c(41.5, 33, 52.5)), width = 10, height = 6,
           caption = list("Pairs by site, ", italic("2026")), label = "fig-pairs")
  add_paragraph(doc, ref("fig-wren"), " and ", ref("fig-pairs"), " show the sites.")
  text <- docx_text(doc)
  expect_true("Figure 1: A wren at the north site" %in% text)
  expect_true("Figure 2: Pairs by site, 2026" %in% text)
  expect_true("Figure 1 and Figure 2 show the sites." %in% text)
  images <- docx_images(doc)
  expect_equal(nrow(images), 2L)
  expect_equal(images$alt[1], "A wren")
  expect_equal(images$width[1], 4 / 2.54 * 72, tolerance = 0.01)
  expect_error(add_image(doc, wren(), label = "fig-x"), class = "tabellion_error_invalid")
  saved(doc)
})

test_that("content is placed before, after and instead of what a label names", {
  doc <- open_docx(template())
  add_table(doc, counts(), caption = "Counts", label = "tab-counts", at = "results")
  add_paragraph(doc, "Before the table.", at = before(label = "tab-counts"))
  add_paragraph(doc, "After the table.", at = after(label = "tab-counts"))
  text <- docx_text(doc)
  i <- match(c("Before the table.", "Table 1: Counts", "After the table."), text)
  expect_false(anyNA(i))
  expect_true(all(diff(i) > 0))
  add_paragraph(doc, "No table this year.", at = replacing(label = "tab-counts"))
  text <- docx_text(doc)
  expect_false("Table 1: Counts" %in% text)
  expect_length(docx_tables(doc), 0L)
  expect_error(add_paragraph(doc, "x", at = before(label = "tab-none")),
               class = "tabellion_error_invalid")
})
