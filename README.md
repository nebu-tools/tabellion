# Tabellion

<img align="right" src="assets/branding/tabellion-logo.webp" alt="Tabellion logo: a hedgehog with pencils among its quills stamps a sheet of paper tied with a ribbon" width="160" height="160">

Tabellion builds and edits Word documents from R and Typst. It does not need
Word, and it changes nothing in a document that it does not touch: every part
and every XML node outside an edit keeps its exact bytes.

<br clear="right">

Tabellion is a Rust engine with a command line and an R package.
[DESIGN.md](DESIGN.md) describes the whole tool; this file says what
works today.

## What works today

The engine core, `nebu-docx`, opens a .docx file, gives access to the XML
tree of each part, applies edits to the tree and saves. A document saved
with no change is the input file, byte for byte. After a change, every zip
entry that did not change keeps its complete record as it was (local header,
extra fields, compressed data, data descriptor, and its central directory
record apart from the offset), and the entries keep their order. In a part
that changed, only the edited nodes are written again, and the result is
always well-formed XML. The engine resolves XML namespaces, so a
document that uses an unusual prefix for Word's namespace works like any
other. It has limits on size, depth and node count, which hold at open and
under edits, so it can open and edit files from people you do not know.

The engine also reads a document. It lists the blocks of the body with
stable ids, styles, heading levels and text, and gives the content of each
paragraph: runs with their formatting, and fields, hyperlinks, bookmarks,
comment ranges, note references, drawings, equations and content controls
between them. It places table cells on the grid with merged cells and
nested tables, and lists fields with code and result, tracked changes with
author and text, comments with their replies, footnotes and endnotes,
bookmarks, pictures, content controls, styles (findable by the name Word
shows in English), numbering definitions and sections
with their headers and footers. Each view has a JSON shape, given in
[`crates/nebu-docx/schema/views.json`](crates/nebu-docx/schema/views.json).
The views are checked against what Word reports for a corpus of test
documents (see [`corpus/`](corpus)).

The numbering engine resolves direct and inherited `numPr`, `numStyleLink`
and `styleLink`, `lvlOverride`, `lvlRestart`, `isLgl` and number formats,
and computes the exact list string Word shows for every numbered paragraph
(`"1."`, `"2.1"`, `"a)"`, bullets), respecting tracked changes.

The engine also writes content into a document. Content is given in the
content model: paragraphs, headings, bulleted and numbered lists, tables
with merged cells, figures with captions, pictures, equations and page
breaks, with text, footnotes, cross-references, links, fields and
equations in the text. Its JSON form is given in
[`crates/nebu-docx/schema/content.json`](crates/nebu-docx/schema/content.json).
The writer puts the content before, after or in place of a block, or at
the end, in the body, a table cell, a content control, a header or
footer, a footnote or a text box. It uses the document's own styles and
adds what is missing as Word defines it. Captions get `SEQ` fields and
cross-references `REF` fields, with the numbers Word would show, and later
captions are numbered again. Lists start at 1, footnotes go into the
footnotes part, pictures into media parts, and tables get a table style
the content defines or the document has. Every other part and every XML
node outside the insertion keep their exact bytes. Each document the tests
write is valid against the ECMA-376 schemas, and a set of them is checked
in Word (see [`corpus/written/`](corpus/written) and
[`corpus/fields/`](corpus/fields)). `tabellion fields` recomputes all
non-layout fields (`SEQ`, `REF` including `\h`/`\n`/`\r`/`\w`, `NOTEREF`,
`STYLEREF` in body, headers and footers, and `TOC` / Table of Figures)
without Word, leaving layout-dependent fields (`PAGE`, `NUMPAGES`,
`PAGEREF`, `DATE`) untouched and changing nothing when nothing is stale.

Content can go in as a tracked change by a named author and date: every
run of it inside `w:ins`, its paragraph marks and table rows marked
inserted, and a block it replaces kept as a tracked deletion. Tracked
replacement of literal text works in every story but comments. Accepting
or rejecting settles insertions, deletions and moves, paragraph marks and
table rows, of one author or of all, and leaves a valid document. The
engine recomputes `SEQ` and plain `REF` field results without Word; the
other fields Word updates (DESIGN.md, "Fields") come later.

### Typst

`tabellion-typst` evaluates Typst source with Typst's own crates and maps
the result to the content model, after the source's show and set rules
have run. Headings, paragraphs with their marks and colours, lists,
tables from the grid Typst resolves (spans, fills, strokes, header rows),
figures with captions and labels, pictures, footnotes, links,
cross-references and math (as Office Math) have Word forms. What has
none is an error that names the construct, the file, the line and the
column; vertical spacing, outlines and bibliographies are left to Word
with a warning. The `tabellion` Typst package, built in as
`@local/tabellion:0.1.0` ([`crates/tabellion-typst/typst/tabellion`](crates/tabellion-typst/typst/tabellion)),
has `table-style` and `styled-table`, so Typst and Word share table
styles.

Typst source is a program, and it runs in the caller's process. It reads
files only under its directory, refuses a symbolic link out of it, and
imports no package but the built-in one unless the caller names a package
directory; nothing is downloaded. Time and memory are bounded only on
request: `insert --typst FILE --timeout SECONDS --max-memory MB` on the
command line, and `add_typst(..., timeout =, max_memory =)` in R, run the
evaluation in a child process that is stopped at the limit. DESIGN.md,
"What bounds an evaluation", has the details.

### The R package

[`r/tabellion`](r/tabellion) is the R interface. It opens a template,
adds data frames as tables in a style of the template, of R or of Typst,
adds Typst, paragraphs, headings, lists, pictures, plots and page breaks
at a place found by heading, bookmark, block id, placeholder, text or
caption label, tracks changes by author and date, accepts and rejects
them, and reads blocks, tables (as typed data frames), text, fields,
comments, revisions, pictures and styles back. Errors are R conditions
with a class per kind. The vignette `report` walks through a whole
report.

```r
library(tabellion)
doc <- open_docx("samples/report-template.docx")
fill_fields(doc, author = "A. Lark", date = "30 June 2026")
counts <- data.frame(Site = c("North", "East"), Visits = c(12L, 9L), Pairs = c(41.5, 33))
add_table(doc, counts, style = "Report Table", caption = "Breeding pairs by site",
          label = "tab-pairs", at = "results")
add_typst(doc, "As @tab-pairs shows, the north site held the most pairs.",
          at = after(label = "tab-pairs"), author = "P. Tanager")
save_docx(doc, "survey.docx")
docx_tables(open_docx("survey.docx"))[[1]]
```

Install it from the repository with a Rust toolchain:

```sh
R CMD INSTALL r/tabellion
```

`tools/stage-r.sh` makes a release copy with every crate vendored, which
builds offline; `.github/workflows/r-package.yml` checks that copy on
Linux, macOS and Windows for the current and the previous R and publishes
it to the branch `r-universe` for R-universe, which builds binaries.

### The command line

`tabellion inspect` prints an outline of a document:

```console
$ tabellion inspect samples/report-template.docx
report-template.docx: 9 blocks in 1 section

KIND       ID  TEXT
title      #0  Breeding bird survey
heading 1  #2  Summary
heading 1  #4  Results
heading 1  #6  Methods

0 tables, 0 images, 1 field, 0 revisions, 0 comments, 0 footnotes, 0 endnotes, 1 bookmark
```

The sample has no paragraph ids, so its blocks are numbered (`#2`). A file
that Word saved has them, and tables and figures appear with their
captions:

```console
$ tabellion inspect corpus/birds.docx
birds.docx: 27 blocks in 2 sections

KIND       ID          TEXT
title      p:70D81267  Breeding bird survey of the Alder Marshes
heading 1  p:43751766  Survey sites
table      t:4B0A3871  Table 1: Sites, visits and counts (5 × 4)
heading 1  p:6E909CDC  Species
figure     p:2FC0B331  Figure 1: A wren at the north site
heading 1  p:3351007F  Methods

2 tables, 2 images, 13 fields, 0 revisions, 0 comments, 1 footnote, 1 endnote, 5 bookmarks
```

With a view it prints that view: `blocks`, `paragraphs`, `styles`,
`tables`, `fields`, `comments`, `revisions`, `images`, `bookmarks`,
`notes`, `sections`, `numbering` or `content-controls`. Add `--json` for
the documented shape. `paragraphs` lists every paragraph of every story,
in table cells, content controls, headers, notes and text boxes too, with
its content.

```console
$ tabellion inspect samples/report-template.docx blocks
#  ID  KIND       STYLE      LEVEL  TEXT
0  #0  paragraph  Title             Breeding bird survey
1  #1  paragraph  Body Text         By {{author}}, {{date}}.
2  #2  paragraph  Heading 1  1      Summary
3  #3  paragraph  Body Text         The summary goes here.
4  #4  paragraph  Heading 1  1      Results
5  #5  paragraph  Body Text         {{results}}
6  #6  paragraph  Heading 1  1      Methods
7  #7  paragraph  Body Text         Describe the survey sites, the counting method and the data her…
8  #8  section

$ tabellion inspect samples/report-template.docx bookmarks --json
{
  "sha256": "858d292ea98cd934c7f8445b5e20baa47239d6088dcd26119b553db5cd1ed105",
  "bookmarks": [
    {
      "name": "summary",
      "id": "1",
      "hidden": false,
      "text": "The summary goes here.",
      "location": {
        "story": "main",
        "part": "word/document.xml",
        "block": "#3"
      }
    }
  ]
}
```

`tabellion text` prints the text as a reader sees it: field results and no
field codes, no hidden text, tracked changes accepted. Tables print as
lines of tab-separated cells. `--revisions rejected` or `current` shows the
text with all changes rejected or with deleted and inserted text both;
`--headers-footers`, `--notes` and `--comments` add those, and
`--no-text-boxes` leaves out text boxes.

```console
$ tabellion text samples/report-template.docx --headers-footers
Breeding bird survey
By {{author}}, {{date}}.
Summary
The summary goes here.
Results
{{results}}
Methods
Describe the survey sites, the counting method and the data here.
Page 1
```

`tabellion insert IN OUT --content FILE` writes content from the content
model's JSON form into a copy of a document. `--at NAME` puts it in place
of the paragraph that holds `{{NAME}}`; `--before`, `--after` and
`--replace` take a block as `inspect` names it (`p:1A2B3C4D`, `#7`) or by
`heading:TEXT`, `bookmark:NAME` or `text:TEXT`; without one the content goes
at the end. Pictures given as files are read relative to the JSON file.
[`samples/survey.json`](samples/survey.json) has a heading, a paragraph
with cross-references and a footnote, a table in a table style it
defines, a nested list and a figure:

```console
$ tabellion insert samples/report-template.docx survey.docx --content samples/survey.json --at results
survey.docx: inserted 6 blocks from samples/survey.json; added the styles Field Green; labels fig-wren, sec-counts, tab-sites
$ tabellion text survey.docx --notes
Breeding bird survey
By {{author}}, {{date}}.
Summary
The summary goes here.
Results
Counts by site
The north site held the most breeding pairs (Table 1); Figure 1 shows a wren there.[1]
Table 1: Breeding pairs by site
Site	Visits	Pairs
North	12	41.5
East	9	33.0
South and west		80.5
Walk the transect at dawn
slowly
stopping every 100 m
Count singing males as pairs

Figure 1: A wren at the north site
The method follows the survey guide; the counts are above.
Methods
Describe the survey sites, the counting method and the data here.

[1] Counted from song between 05:00 and 08:00.
```

`tabellion table IN OUT --target LABEL --csv FILE` replaces the table
under the caption that carries the label with the CSV rows; the
caption and the table style stay. `tabellion image IN OUT --target
LABEL --file PICTURE` swaps the figure's picture for a file of the
same kind. `tabellion replace IN OUT --find TEXT --with TEXT` swaps
literal text in every story but comments — the body with its tables
and text boxes, headers and footers, footnotes and endnotes — and
refuses matches it cannot cut through, such as a field, a hyperlink
or another object, writing nothing then. The replacement takes the
first run's formatting:

```console
$ tabellion table survey.docx survey-table.docx --target tab-sites --csv samples/sites.csv
survey-table.docx: replaced table tab-sites (3 × 2)
$ tabellion image survey-table.docx survey-image.docx --target fig-wren --file samples/wren.png
survey-image.docx: replaced image fig-wren (word/media/image-d65fbbadf928bb1d.png)
$ tabellion replace survey-image.docx survey-final.docx --find dawn --with daybreak
survey-final.docx: replaced "dawn" with "daybreak" (1 occurrence in 1 paragraph)
$ tabellion text survey-final.docx
Breeding bird survey
By {{author}}, {{date}}.
Summary
The summary goes here.
Results
Counts by site
The north site held the most breeding pairs (Table 1); Figure 1 shows a wren there.
Table 1: Breeding pairs by site
Site	Visits
North	12
East	9
Walk the transect at daybreak
slowly
stopping every 100 m
Count singing males as pairs

Figure 1: A wren at the north site
The method follows the survey guide; the counts are above.
Methods
Describe the survey sites, the counting method and the data here.
```

`tabellion insert` also takes `--typst FILE`, a Typst file, with
`--timeout SECONDS` and `--max-memory MB` to bound its evaluation (exit
status 4 and 5 when it reaches them), and `--author NAME`, which writes
the content as a tracked insertion.
`tabellion fields IN OUT` recomputes `SEQ` and plain `REF` results.
`tabellion tables FILE DIR` and `tabellion images FILE DIR` write each
table as a CSV file and each embedded picture as a file. `tabellion accept IN OUT` and `tabellion reject IN OUT` settle tracked changes, of
one `--author` or of all; `replace --author NAME` tracks its change.
`tabellion compare OLD NEW DIFF [--author A] [--date ISO8601] [--json]`
aligns blocks by content, runs word-level diffs in changed paragraphs and
table cells, and records formatting-only changes as `rPrChange` and
`pPrChange`; untouched blocks of `NEW` keep their bytes.
`tabellion convert INPUT OUTPUT` converts bidirectionally between Word
(`.docx`), Typst (`.typ`), pandoc-compatible Markdown (`.md`), and Tabellion's
content model JSON (`.json`), inferring formats from file extensions (or
`--from`/`--to`). Converting from `.docx` supports `--revisions
accepted|rejected|current` and `--pack FILE`, extracts embedded images into
`<stem>_media/`, and emits `#keep("<block-id>")` in Typst for content controls
and text boxes. Converting to `.docx` takes `--template FILE` (and optional
`--source FILE` for `#keep` blocks, `--pack FILE`, `--author NAME`, `--timeout`,
and `--max-memory`) and copies kept blocks byte-for-byte with their package
relationships, media, styles, numbering, notes, and bookmarks:

```sh
tabellion convert report.docx report.typ
tabellion convert report.docx report.md
tabellion convert report.docx report.json
tabellion convert fragment.typ out.docx --template samples/report-template.docx --source report.docx
tabellion convert notes.md out.docx --template samples/report-template.docx
```

`tabellion bench FILE --find TEXT --with TEXT`
times a replacement without writing anything.

`tabellion fill IN OUT` fills a template's fields and content slots in one
step. `--pack FILE` loads a TOML pack (see [`samples/report.pack.toml`](samples/report.pack.toml))
that pins template SHA-256 digests, maps style roles, caption labels, fields,
number formats, extra protected prefixes and post-build checks. `--set KEY=VALUE`
fills fields across body, headers and footers; repeatable `--at SLOT` pairs
with `--typst FILE` or `--content FILE` to fill placeholder slots; `--track`
or `--author NAME` tracks the edits; `--strict` fails without writing when
pack checks report remaining placeholders or example text.

`tabellion apply IN OPS.JSON OUT` runs a JSON list of document operations
(`set_cells`, `replace`, `insert`, `replace_text`, `set_caption`,
`replace_image`, `delete`, `update_fields`) atomically: if any target,
protection rule, foreign pending revision or structural boundary fails,
nothing is written. Changes are tracked by default unless `"track": false`
is set, and operations targeting `#index` block ids require `"sha256"`.

By default, with or without a pack, content controls whose tag starts with
`siglum:cite:` or `siglum:bibliography` are protected: edits refuse to
change, replace, remove or cut through them unless `allow_protected` is set.

`tabellion roundtrip IN OUT` opens a document, saves it unchanged and checks
that the copy is the same file, byte for byte:

```console
$ tabellion roundtrip samples/report-template.docx copy.docx
copy.docx: identical to samples/report-template.docx, all 5611 bytes
```

Every command exits with 0 on success, 1 when `roundtrip` finds that the
copy differs, 2 for a wrong command line, 3 when a file cannot be read or
written, is not a Word document tabellion can read, or holds content that
cannot be written where it is asked to go, and 70 for an internal error. A file that cannot be read gives one line on standard
error. A wrong command line gives several lines on standard error: what is
wrong, the usage of the command or the values an option takes, and a
pointer to `--help`.

## Build and test

You need Rust 1.92 or later.

```sh
cargo build --release
cargo test
```

The tests use the sample template in `samples/` and a large document that
they generate from it. To write that document to a file:

```sh
cargo run --release -p nebu-docx --example generate -- samples/report-template.docx 300 large.docx
```

`tools/xmlconf.sh` downloads the W3C XML Conformance Test Suite and runs
the parser over it.

On a Windows machine with Word, `tools/word/check.sh` opens files in a Word
instance of its own and reports what Word makes of them. See DESIGN.md,
"With Word, where it is available". `corpus/build.sh` makes the test
corpus and Word's readings of it with that script, and
`tools/word/written.sh` has Word read the documents the writer's tests
make (`corpus/written/`).

`cargo run --release -p nebu-docx --example chapters -- samples/report-template.docx 300`
times inserting 300 chapters.

`cargo run --release -p nebu-docx --example views -- FILE` times opening a
document and each view.

## Licence

[GNU Affero General Public License, version 3](LICENSE).

The logo is a stand-in sketch until a hand-painted one replaces it.
