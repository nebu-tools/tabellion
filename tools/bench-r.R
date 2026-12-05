# Times add_table from R, with the installed package:
#
#   Rscript tools/bench-r.R
#
# 1. One data frame of 10,000 rows by 10 columns into the sample template,
#    and saving the result.
# 2. A document with 500 tables: 500 calls of add_table, each a data frame
#    of 20 rows by 5 columns; then one more table into the document of 500
#    tables, and saving it.
# Each step is the median of five runs, in seconds.
library(tabellion)
template <- system.file("examples", "report-template.docx", package = "tabellion")
median_time <- function(f, n = 5) median(replicate(n, system.time(f())[["elapsed"]]))

set.seed(1)
big <- data.frame(
  Site = sprintf("Site %05d", 1:10000),
  Visits = sample(1:30, 10000, TRUE),
  Pairs = round(runif(10000, 0, 80), 2),
  Wrens = sample(0:20, 10000, TRUE),
  Robins = sample(0:20, 10000, TRUE),
  Warblers = sample(0:20, 10000, TRUE),
  Surveyed = as.Date("2026-04-01") + sample(0:90, 10000, TRUE),
  Habitat = factor(sample(c("reed", "scrub", "wood"), 10000, TRUE)),
  Change = round(rnorm(10000), 3),
  Observer = sample(c("A", "B", "C"), 10000, TRUE)
)
small <- big[1:20, 1:5]
out <- tempfile(fileext = ".docx")

t_big <- median_time(function() {
  doc <- open_docx(template)
  add_table(doc, big, caption = "All sites", label = "tab-all")
})
doc <- open_docx(template)
add_table(doc, big, caption = "All sites", label = "tab-all")
t_big_save <- median_time(function() save_docx(doc, out))

t_500 <- median_time(function() {
  doc <- open_docx(template)
  for (i in 1:500) add_table(doc, small)
}, n = 3)
doc <- open_docx(template)
for (i in 1:500) add_table(doc, small, caption = sprintf("Sites, part %d", i))
t_501 <- median_time(function() add_table(doc, small), n = 5)
t_500_save <- median_time(function() save_docx(doc, out))

cat(sprintf("add_table, 10,000 x 10, into the template:  %.2f s\n", t_big))
cat(sprintf("save_docx of that document:                  %.2f s\n", t_big_save))
cat(sprintf("500 x add_table (20 x 5) into the template:  %.2f s (%.1f ms per table)\n", t_500, t_500 / 500 * 1000))
cat(sprintf("add_table into a document of 500 tables:     %.1f ms\n", t_501 * 1000))
cat(sprintf("save_docx of the document of 500 tables:     %.2f s\n", t_500_save))
