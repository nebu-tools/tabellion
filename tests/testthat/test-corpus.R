test_that("the package still writes the documents Word read", {
  corpus <- testthat::test_path("..", "..", "..", "..", "corpus", "r")
  skip_if_not(file.exists(file.path(corpus, "build.R")), "corpus/r is in the repository only")
  out <- tempfile()
  dir.create(out)
  status <- system2(file.path(R.home("bin"), "Rscript"), c(file.path(corpus, "build.R"), out),
                    stdout = FALSE, stderr = FALSE)
  expect_equal(status, 0L)
  for (f in list.files(corpus, pattern = "^[a-z-]+\\.docx$")) {
    expect_identical(
      readBin(file.path(out, f), "raw", file.size(file.path(out, f))),
      readBin(file.path(corpus, f), "raw", file.size(file.path(corpus, f))),
      label = f
    )
  }
})
