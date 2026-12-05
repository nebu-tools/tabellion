test_that("errors are R conditions with a class per kind", {
  expect_error(open_docx(file.path(tempdir(), "missing.docx")), class = "tabellion_error_io")
  not_docx <- tempfile(fileext = ".docx")
  writeLines("not a zip", not_docx)
  expect_error(open_docx(not_docx), class = "tabellion_error_not_docx")
  doc <- open_docx(template())
  expect_error(add_paragraph(doc, "x", style = "No Such Style"), class = "tabellion_error_invalid")
  expect_error(add_heading(doc, "x", label = "has space"), class = "tabellion_error_invalid")
  expect_error(add_paragraph(doc, "x", at = before(heading = "Nowhere")), "Nowhere",
               class = "tabellion_error")
  expect_error(add_paragraph(doc, "x", author = "A", date = "yesterday"),
               class = "tabellion_error_invalid")
  expect_error(save_docx(list(), "x.docx"), class = "tabellion_error_invalid")
  # A refused call leaves the document as it was.
  expect_identical(docx_text(doc), docx_text(open_docx(template())))
})

test_that("a panic in the engine is an R error and the session goes on", {
  err <- tryCatch(.Call("wrap__engine_panic_probe", PACKAGE = "tabellion"), error = identity)
  expect_equal(err$error, "internal")
  err <- tryCatch(tabellion:::engine("engine_panic_probe"), error = identity)
  expect_s3_class(err, "tabellion_error_internal")
  expect_match(conditionMessage(err), "the panic probe")
  doc <- open_docx(template())
  expect_gt(nrow(docx_blocks(doc)), 0L)
})
