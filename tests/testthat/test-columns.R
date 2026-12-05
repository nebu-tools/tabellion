test_that("date-times keep their zone and their missing values", {
  doc <- open_docx(template())
  ct <- as.POSIXct(c("2026-05-02 06:30:00", NA, "2026-05-09 18:05:00"), tz = "America/New_York")
  lt <- as.POSIXlt(c("2026-05-02 06:30:15", NA, "2026-05-09 18:05:00"), tz = "Europe/Berlin")
  local <- as.POSIXct(c("2026-05-02 06:30:00", "2026-05-03 07:00:00", NA), tz = "")
  add_table(doc, data.frame(ct = ct, lt = I(lt), local = local), na = "-")
  t <- docx_tables(doc, convert = FALSE)[[1]]
  expect_equal(t$ct, c("2026-05-02 06:30 EDT", "-", "2026-05-09 18:05 EDT"))
  expect_equal(t$lt, c("2026-05-02 06:30:15 CEST", "-", "2026-05-09 18:05:00 CEST"))
  expect_equal(t$local, c("2026-05-02 06:30", "2026-05-03 07:00", "-"))
  # A POSIXlt column put in by hand, which data.frame() would convert.
  df <- data.frame(site = c("North", "East", "South"))
  df$when <- lt
  expect_true(inherits(df$when, "POSIXlt"))
  add_table(doc, df, na = "-")
  expect_equal(docx_tables(doc, convert = FALSE)[[2]]$when, t$lt)
})

test_that("durations and clock times are numbers with their units", {
  doc <- open_docx(template())
  dt <- as.difftime(c(1.5, NA, 30), units = "mins")
  hms <- structure(c(3723, NA, -61, 0.25), class = c("hms", "difftime"), units = "secs")
  add_table(doc, data.frame(dt = c(dt, 2)), na = "-")
  expect_equal(docx_tables(doc, convert = FALSE)[[1]]$dt, c("1.5 mins", "-", "30.0 mins", "2.0 mins"))
  df <- data.frame(n = 1:4)
  df$t <- hms
  add_table(doc, df, na = "-")
  expect_equal(docx_tables(doc, convert = FALSE)[[2]]$t,
               c("01:02:03", "-", "−00:01:01", "00:00:00.25"))
})

test_that("a list column takes cells of one value each, of any type", {
  doc <- open_docx(template())
  df <- data.frame(n = 1:5)
  df$v <- list(1.5, "text", as.Date("2026-05-02"),
               as.POSIXlt("2026-05-02 06:30", tz = "UTC"), NULL)
  add_table(doc, df, na = "-")
  expect_equal(docx_tables(doc, convert = FALSE)[[1]]$v,
               c("1.5", "text", "2026-05-02", "2026-05-02 06:30 UTC", "-"))
})

test_that("text that is not UTF-8 is converted or refused by column", {
  doc <- open_docx(template())
  latin1 <- iconv("Grün", "UTF-8", "latin1")
  expect_equal(Encoding(latin1), "latin1")
  add_table(doc, data.frame(site = latin1, n = 1L))
  expect_equal(docx_tables(doc, convert = FALSE)[[1]]$site, "Grün")
  bad <- "caf\xe9"
  Encoding(bad) <- "bytes"
  expect_error(add_table(doc, data.frame(n = 1:2, site = c("ok", bad))),
               "row 2 of the column site is not UTF-8", class = "tabellion_error_invalid")
  invalid <- rawToChar(as.raw(c(0x61, 0xff)))
  expect_error(add_table(doc, data.frame(code = invalid)),
               "column code is not UTF-8", class = "tabellion_error_invalid")
  f <- factor(c("ok", "fine"))
  levels(f)[2] <- bad
  expect_error(add_table(doc, data.frame(kind = f)), "column kind is not UTF-8",
               class = "tabellion_error_invalid")
  named <- data.frame(1L)
  names(named) <- bad
  expect_error(add_table(doc, named), "name of column 1 is not UTF-8",
               class = "tabellion_error_invalid")
})

test_that("a data frame with 5,000 columns makes one table", {
  doc <- open_docx(template())
  wide <- as.data.frame(matrix(seq_len(2 * 5000), nrow = 2))
  add_table(doc, wide)
  t <- docx_tables(doc, convert = FALSE)[[1]]
  expect_equal(ncol(t), 5000L)
  expect_equal(t[[5000]], c("9999", "10000"))
  saved(doc)
})

test_that("a point as the thousands mark gives no warning for whole numbers", {
  doc <- open_docx(template())
  expect_silent(add_table(doc, data.frame(n = c(1234L, 5L), x = c(1234.5, 2)),
                          decimal_mark = ",", big_mark = "."))
  t <- docx_tables(doc, convert = FALSE)[[1]]
  expect_equal(t$n, c("1.234", "5"))
  expect_equal(t$x, c("1.234,5", "2,0"))
})
