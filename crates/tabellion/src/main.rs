//! The tabellion command line.

mod bounded;
mod convert_cli;
mod inspect;
mod layout;
mod pack_cli;

#[global_allocator]
static ALLOC: tabellion_typst::memory::Counting = tabellion_typst::memory::Counting;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use nebu_docx::{Document, Revisions, TextOptions};

/// Exit codes. Usage errors exit with 2, from the argument parser.
const DIFFERS: u8 = 1;
const FAILED: u8 = 3;
const INTERNAL: u8 = 70;

#[derive(Parser)]
#[command(
    name = "tabellion",
    version,
    about = "Build and edit Word documents without Word",
    after_help = "Exit status: 0 on success, 1 if roundtrip finds the copy differs, 2 for a \
                  wrong command line, 3 if a file cannot be read or written, is not a Word \
                  document tabellion can read, or holds content that cannot be written where \
                  asked, 4 if a Typst evaluation ran past --timeout, 5 if it needed more \
                  memory than --max-memory, 70 for an internal error."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show what a document holds: an outline, or one view of it.
    ///
    /// Without a view, prints the headings with their level, the tables and
    /// figures with their ids and captions, and counts of comments,
    /// revisions, fields and notes.
    Inspect {
        /// The document.
        file: PathBuf,
        /// The view to print.
        view: Option<View>,
        /// Print JSON in the shape crates/nebu-docx/schema/views.json gives.
        #[arg(long)]
        json: bool,
    },
    /// Print the text of a document as a reader sees it.
    ///
    /// Paragraphs are lines; a table's rows are lines of tab-separated
    /// cells. Field results are text, field codes are not.
    Text {
        /// The document.
        file: PathBuf,
        /// Which text tracked changes leave: accepted (inserted text in,
        /// deleted text out), rejected (the other way round) or current
        /// (both).
        #[arg(long, value_enum, default_value = "accepted")]
        revisions: RevisionView,
        /// Print each section's header before it and its footer after it.
        #[arg(long)]
        headers_footers: bool,
        /// Mark note references as [1] and print the notes at the end.
        #[arg(long)]
        notes: bool,
        /// Print the comments at the end.
        #[arg(long)]
        comments: bool,
        /// Leave out the text of text boxes.
        #[arg(long)]
        no_text_boxes: bool,
    },
    /// Insert content from the content model's JSON form.
    ///
    /// The place is one of --before, --after or --replace with a locator
    /// (p:ID, t:ID, #INDEX, heading:TEXT, bookmark:NAME, placeholder:NAME
    /// or text:TEXT), or --at NAME for the paragraph that holds {{NAME}};
    /// without one, the content goes at the end of the body. Pictures given
    /// as files are read relative to the JSON file.
    #[command(group(clap::ArgGroup::new("place").args(["before", "after", "replace", "at"])))]
    #[command(group(clap::ArgGroup::new("source").required(true).args(["content", "typst"])))]
    Insert {
        /// The document to read.
        input: PathBuf,
        /// Where to write the result.
        output: PathBuf,
        /// The content: JSON in the shape crates/nebu-docx/schema/content.json gives.
        #[arg(long, value_name = "FILE")]
        content: Option<PathBuf>,
        /// The content: a Typst file, evaluated with its show and set rules.
        #[arg(long, value_name = "FILE")]
        typst: Option<PathBuf>,
        /// Before the block the locator names.
        #[arg(long, value_name = "LOCATOR")]
        before: Option<String>,
        /// After the block the locator names.
        #[arg(long, value_name = "LOCATOR")]
        after: Option<String>,
        /// Instead of the block the locator names.
        #[arg(long, value_name = "LOCATOR")]
        replace: Option<String>,
        /// Instead of the paragraph that holds {{NAME}}.
        #[arg(long, value_name = "NAME")]
        at: Option<String>,
        /// Write the new blocks as a tracked insertion by this author.
        #[arg(long, value_name = "AUTHOR")]
        author: Option<String>,
        /// Stop the Typst evaluation after this many seconds (exit status
        /// 4). It then runs in a child process of its own.
        #[arg(long, value_name = "SECONDS", requires = "typst")]
        timeout: Option<f64>,
        /// Stop the Typst evaluation when it holds more than this many
        /// megabytes of memory (exit status 5). It then runs in a child
        /// process of its own.
        #[arg(long, value_name = "MB", requires = "typst")]
        max_memory: Option<u64>,
    },
    /// The child process of `insert --typst` with --timeout or
    /// --max-memory: prints the content of a Typst file as JSON.
    #[command(hide = true)]
    EvalTypst {
        file: PathBuf,
        #[arg(long, value_name = "MB")]
        max_memory: Option<u64>,
    },
    /// Update the results of fields without Word.
    ///
    /// Recomputes every non-layout field (SEQ, REF including \h/\n/\r/\w,
    /// NOTEREF, STYLEREF in body, headers and footers, and TOC / Table of
    /// Figures); fields only Word can compute keep their results. Prints how
    /// many fields changed.
    Fields {
        /// The document to read.
        input: PathBuf,
        /// Where to write the result.
        output: PathBuf,
    },
    /// Write each table to a file of its own.
    ///
    /// One file per table in document order, named table-1.csv,
    /// table-2.csv and so on; nested tables get files of their own. A
    /// merged cell leaves its grid positions empty. Refuses to
    /// overwrite existing files.
    Tables {
        /// The document to read.
        file: PathBuf,
        /// The directory to write into, made when missing.
        dir: PathBuf,
        /// The file shape.
        #[arg(long, value_enum, default_value = "csv")]
        format: TableFormat,
    },
    /// Time a text replacement without writing anything.
    ///
    /// Runs the same sweep as `replace` — every story but comments, or
    /// the block the locator names — and reports how long the sweep and
    /// one single-paragraph replacement took. Fails when a replacement
    /// costs more than twice the 20 ms budget. With an author the
    /// replacement is tracked.
    Bench {
        /// The document to read.
        input: PathBuf,
        /// The literal text to find.
        #[arg(long, value_name = "TEXT")]
        find: String,
        /// The literal replacement; empty deletes the matches.
        #[arg(long, value_name = "TEXT")]
        with: String,
        /// Track the replacement by this author.
        #[arg(long, value_name = "AUTHOR")]
        author: Option<String>,
        /// Only paragraphs of the block the locator names.
        #[arg(long, value_name = "LOCATOR")]
        block: Option<String>,
    },
    /// Write each embedded picture to a file of its own.
    ///
    /// One file per image in document order, named after the part that
    /// holds it. Linked pictures have no bytes to write and are
    /// skipped. Refuses to overwrite existing files.
    Images {
        /// The document to read.
        file: PathBuf,
        /// The directory to write into, made when missing.
        dir: PathBuf,
    },
    /// Replace a table from a CSV file.
    ///
    /// The target names the table's label: the table under the caption
    /// that carries the label is replaced by the CSV rows, one row of
    /// text cells per record. The caption and the table style stay; a
    /// repeating header row does not carry over.
    Table {
        /// The document to read.
        input: PathBuf,
        /// Where to write the result.
        output: PathBuf,
        /// The label of the table to replace.
        #[arg(long, value_name = "LABEL")]
        target: String,
        /// The CSV file to read the table from.
        #[arg(long, value_name = "FILE")]
        csv: PathBuf,
    },
    /// Replace a picture with a file of the same kind.
    ///
    /// The target names the figure's label: the picture the captioned
    /// figure shows is replaced by the file, which must be a picture of
    /// the same kind. The drawing keeps its placed size.
    Image {
        /// The document to read.
        input: PathBuf,
        /// Where to write the result.
        output: PathBuf,
        /// The label of the figure whose picture to replace.
        #[arg(long, value_name = "LABEL")]
        target: String,
        /// The picture file to read the new bytes from.
        #[arg(long, value_name = "FILE")]
        file: PathBuf,
    },
    /// Replace literal text in the paragraphs a reader sees.
    ///
    /// Every occurrence of the find text is replaced in each paragraph of
    /// every story but comments: the body with its tables and text boxes,
    /// headers and footers, footnotes and endnotes. The replacement takes
    /// the first run's formatting. With an author the replacement is
    /// tracked. A paragraph that refuses — a match inside a field, a
    /// hyperlink or another object — aborts the command and names every
    /// refused paragraph, and nothing is written.
    Replace {
        /// The document to read.
        input: PathBuf,
        /// Where to write the result.
        output: PathBuf,
        /// The literal text to find.
        #[arg(long, value_name = "TEXT")]
        find: String,
        /// The literal replacement; empty deletes the matches.
        #[arg(long, value_name = "TEXT")]
        with: String,
        /// Only paragraphs of the block the locator names.
        #[arg(long, value_name = "LOCATOR")]
        block: Option<String>,
        /// Track the replacement by this author.
        #[arg(long, value_name = "AUTHOR")]
        author: Option<String>,
        /// Print the report as JSON for programs.
        #[arg(long)]
        json: bool,
    },
    /// Accept tracked revisions.
    ///
    /// Settles every insertion, deletion and move by the author — or by
    /// anyone, when no author is given — and prints how many records
    /// settled.
    Accept {
        /// The document to read.
        input: PathBuf,
        /// Where to write the result.
        output: PathBuf,
        /// Only revisions by this author.
        #[arg(long, value_name = "AUTHOR")]
        author: Option<String>,
        /// Print the report as JSON for programs.
        #[arg(long)]
        json: bool,
    },
    /// Reject tracked revisions.
    ///
    /// Settles every insertion, deletion and move by the author — or by
    /// anyone, when no author is given — and prints how many records
    /// settled.
    Reject {
        /// The document to read.
        input: PathBuf,
        /// Where to write the result.
        output: PathBuf,
        /// Only revisions by this author.
        #[arg(long, value_name = "AUTHOR")]
        author: Option<String>,
        /// Print the report as JSON for programs.
        #[arg(long)]
        json: bool,
    },
    /// Fill a template's fields and content slots, optionally using a pack.
    ///
    /// Replaces --set KEY=VALUE fields across cover, body, headers and footers
    /// (as the pack defines, or {{KEY}} by default), fills repeatable --at SLOT
    /// placeholders with paired --typst or --content files, updates fields, and
    /// runs pack checks.
    Fill {
        /// The template document to read.
        input: PathBuf,
        /// Where to write the filled document.
        output: PathBuf,
        /// Pack TOML file describing template styles, fields, captions and checks.
        #[arg(long, value_name = "FILE")]
        pack: Option<PathBuf>,
        /// Set a template field (KEY=VALUE); repeatable.
        #[arg(long = "set", value_name = "KEY=VALUE")]
        set: Vec<String>,
        /// Placeholder slot name to fill (paired in order with --typst or --content); repeatable.
        #[arg(long = "at", value_name = "SLOT")]
        at: Vec<String>,
        /// Typst file to fill the paired --at slot; repeatable.
        #[arg(long = "typst", value_name = "FILE")]
        typst: Vec<PathBuf>,
        /// Content JSON file to fill the paired --at slot; repeatable.
        #[arg(long = "content", value_name = "FILE")]
        content: Vec<PathBuf>,
        /// Track changes by this author.
        #[arg(long, value_name = "AUTHOR")]
        author: Option<String>,
        /// Track changes using --author or the pack's [tracking].author.
        #[arg(long)]
        track: bool,
        /// Allow editing protected content controls and protected pack kinds.
        #[arg(long)]
        allow_protected: bool,
        /// Fail and write nothing if pack checks report any findings.
        #[arg(long)]
        strict: bool,
        /// Stop Typst evaluation after this many seconds (exit status 4).
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<f64>,
        /// Stop Typst evaluation when it holds more than this many megabytes (exit status 5).
        #[arg(long, value_name = "MB")]
        max_memory: Option<u64>,
        /// Print the report as JSON for programs.
        #[arg(long)]
        json: bool,
    },
    /// Apply a JSON list of document operations atomically.
    ///
    /// Checks every target, protection rule, pending revision and structural
    /// boundary before saving; if any operation fails, nothing is written.
    Apply {
        /// The document to read.
        input: PathBuf,
        /// The JSON operations file.
        ops: PathBuf,
        /// Where to write the result.
        output: PathBuf,
        /// Optional pack TOML file (overrides any pack field in the JSON file).
        #[arg(long, value_name = "FILE")]
        pack: Option<PathBuf>,
        /// Print the report as JSON for programs.
        #[arg(long)]
        json: bool,
    },
    /// Compare two documents and write the new one with differences tracked.
    ///
    /// Aligns blocks by content, computes word-level diffs inside changed
    /// paragraphs and table cells, and records formatting-only changes as
    /// rPrChange and pPrChange. Untouched blocks of NEW keep their bytes.
    Compare {
        /// The original document.
        old: PathBuf,
        /// The revised document.
        new: PathBuf,
        /// Where to write the redlined document.
        output: PathBuf,
        /// Author name stamped on tracked changes (default: tabellion).
        #[arg(long, value_name = "AUTHOR")]
        author: Option<String>,
        /// ISO-8601 UTC timestamp for tracked changes (default: current time).
        #[arg(long, value_name = "ISO8601")]
        date: Option<String>,
        /// Print the summary as JSON for programs.
        #[arg(long)]
        json: bool,
    },
    /// Open a document, save it unchanged, and compare the two files.
    ///
    /// Exits with 0 if OUT is IN byte for byte, and 1 if they differ.
    Roundtrip {
        /// The document to read.
        input: PathBuf,
        /// Where to write the copy.
        output: PathBuf,
    },
    /// Convert between Word (.docx), Typst (.typ), Markdown (.md), and JSON (.json).
    ///
    /// Formats are inferred from file extensions unless overridden with --from or --to.
    /// Word -> Typst emits #keep("<block-id>") for content controls and text boxes so
    /// Typst -> Word copies them byte-for-byte from --source (or --template).
    Convert {
        /// Input file (.docx, .typ, .md, or .json).
        input: PathBuf,
        /// Output file (.docx, .typ, .md, or .json).
        output: PathBuf,
        /// Template .docx when writing a Word document.
        #[arg(long, value_name = "FILE")]
        template: Option<PathBuf>,
        /// Source .docx for #keep("...") blocks when writing a Word document.
        #[arg(long, value_name = "FILE")]
        source: Option<PathBuf>,
        /// Optional pack TOML file for style roles and captions.
        #[arg(long, value_name = "FILE")]
        pack: Option<PathBuf>,
        /// Which text tracked changes leave when reading .docx: accepted, rejected, or current.
        #[arg(long, value_enum, default_value = "accepted")]
        revisions: RevisionView,
        /// Write new blocks as tracked insertions by this author (when writing .docx).
        #[arg(long, value_name = "AUTHOR")]
        author: Option<String>,
        /// Override input format (docx, typst, markdown, json).
        #[arg(long, value_enum)]
        from: Option<convert_cli::ConvertFormat>,
        /// Override output format (docx, typst, markdown, json).
        #[arg(long, value_enum)]
        to: Option<convert_cli::ConvertFormat>,
        /// Stop Typst evaluation after this many seconds (exit status 4).
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<f64>,
        /// Stop Typst evaluation when it holds more than this many megabytes of memory (exit status 5).
        #[arg(long, value_name = "MB")]
        max_memory: Option<u64>,
        /// Print the summary as JSON for programs.
        #[arg(long)]
        json: bool,
    },
}

/// The views `inspect` prints.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum View {
    Blocks,
    Paragraphs,
    Styles,
    Tables,
    Fields,
    Comments,
    Revisions,
    Images,
    Bookmarks,
    Notes,
    Sections,
    Numbering,
    ContentControls,
}

#[derive(Clone, Copy, ValueEnum)]
enum RevisionView {
    Accepted,
    Rejected,
    Current,
}

/// The file shapes `tables` writes.
#[derive(Clone, Copy, ValueEnum)]
enum TableFormat {
    Csv,
}

fn open(path: &Path) -> Result<Document, String> {
    Document::open(path).map_err(|e| match e {
        nebu_docx::Error::Io { source, .. } => format!("cannot read {}: {source}", path.display()),
        e => format!("{}: {e}", path.display()),
    })
}

fn text(file: &Path, options: &TextOptions) -> Result<(), String> {
    let mut doc = open(file)?;
    let t = doc
        .views()
        .map_err(|e| format!("{}: {e}", file.display()))?
        .text(options);
    layout::emit(&t);
    Ok(())
}

struct InsertArgs<'a> {
    input: &'a Path,
    output: &'a Path,
    content: Option<&'a Path>,
    typst: Option<&'a Path>,
    before: &'a Option<String>,
    after: &'a Option<String>,
    replace: &'a Option<String>,
    at: &'a Option<String>,
    author: &'a Option<String>,
    bounds: bounded::Bounds,
}

fn insert(a: InsertArgs<'_>) -> Result<bool, String> {
    use nebu_docx::{Content, Locator, Place, WriteOptions};
    let mut doc = open(a.input)?;
    // Exactly one source: the argument group enforces it.
    let (source, content) = match (a.content, a.typst) {
        (Some(path), None) => {
            let json =
                std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            let content =
                Content::from_json(&json).map_err(|e| format!("{}: {e}", path.display()))?;
            (path, content)
        }
        (None, Some(path)) if a.bounds.any() => (path, bounded::content(path, a.bounds)?),
        (None, Some(path)) => {
            // Errors and warnings name the file and the line themselves.
            let input = tabellion_typst::Input::file(path).map_err(|e| e.to_string())?;
            let done = tabellion_typst::convert(&input).map_err(|e| e.to_string())?;
            for w in &done.warnings {
                eprintln!("warning: {w}");
            }
            (path, done.content)
        }
        _ => return Err("give exactly one of --content and --typst".to_string()),
    };
    let at = |e: nebu_docx::Error| format!("{}: {e}", a.input.display());
    let place = {
        let mut found = |loc: &str| -> Result<nebu_docx::xml::NodeId, String> {
            let l: Locator = loc.parse().map_err(|e: nebu_docx::Error| e.to_string())?;
            Ok(doc.views().map_err(at)?.locate(&l).map_err(at)?.node)
        };
        match (a.before, a.after, a.replace, a.at) {
            (Some(l), ..) => Place::Before(found(l)?),
            (_, Some(l), ..) => Place::After(found(l)?),
            (_, _, Some(l), _) => Place::Replace(found(l)?),
            (.., Some(name)) => {
                let l = Locator::placeholder(name).map_err(|e| e.to_string())?;
                Place::Replace(doc.views().map_err(at)?.locate(&l).map_err(at)?.node)
            }
            _ => Place::End,
        }
    };
    let dir = source
        .parent()
        .map(|p| {
            if p.as_os_str().is_empty() {
                Path::new(".")
            } else {
                p
            }
        })
        .map(Path::to_path_buf);
    let mut opts = WriteOptions::for_content(&content, dir);
    if let Some(author) = a.author {
        use nebu_docx::Track;
        opts.track = Some(Track::now(author));
    }
    let done = doc
        .insert(place, &content.blocks, &opts)
        .map_err(|e| format!("{}: {e}", source.display()))?;
    doc.save(a.output).map_err(|e| e.to_string())?;
    let n = content.blocks.len();
    let mut line = format!(
        "{}: inserted {n} {} from {}",
        a.output.display(),
        if n == 1 { "block" } else { "blocks" },
        source.display()
    );
    if !done.styles_added.is_empty() {
        line.push_str(&format!(
            "; added the styles {}",
            done.styles_added.join(", ")
        ));
    }
    if !done.labels.is_empty() {
        let names: Vec<&str> = done.labels.iter().map(|(l, _)| l.as_str()).collect();
        line.push_str(&format!("; labels {}", names.join(", ")));
    }
    if done.renumbered > 0 {
        line.push_str(&format!("; renumbered {} later fields", done.renumbered));
    }
    println!("{line}");
    Ok(true)
}

fn fields(input: &Path, output: &Path) -> Result<bool, String> {
    let mut doc = open(input)?;
    let n = doc
        .update_fields()
        .map_err(|e| format!("{}: {e}", input.display()))?;
    doc.save(output).map_err(|e| e.to_string())?;
    println!(
        "{}: updated {n} {}",
        output.display(),
        if n == 1 { "field" } else { "fields" }
    );
    Ok(true)
}

fn tables(file: &Path, dir: &Path, format: TableFormat) -> Result<bool, String> {
    let mut doc = open(file)?;
    let views = doc
        .views()
        .map_err(|e| format!("{}: {e}", file.display()))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot write {}: {e}", dir.display()))?;
    let mut count = 0;
    for table in views.tables() {
        count += 1;
        let name = match format {
            TableFormat::Csv => format!("table-{count}.csv"),
        };
        let path = dir.join(name);
        let file = std::fs::File::create_new(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                format!("{}: file exists, refusing to overwrite", path.display())
            } else {
                format!("cannot write {}: {e}", path.display())
            }
        })?;
        // The writer's default LF terminators; tests parse the files back.
        let mut out = csv::Writer::from_writer(file);
        for row in &table.rows {
            let record: Vec<&str> = row
                .iter()
                .map(|cell| cell.as_deref().unwrap_or(""))
                .collect();
            out.write_record(&record)
                .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        }
        out.flush()
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    println!(
        "{}: wrote {count} {}",
        dir.display(),
        if count == 1 { "table" } else { "tables" }
    );
    Ok(true)
}

fn images(file: &Path, dir: &Path) -> Result<bool, String> {
    let mut doc = open(file)?;
    let parts: Vec<Option<String>> = doc
        .views()
        .map_err(|e| format!("{}: {e}", file.display()))?
        .images()
        .iter()
        .map(|image| image.part.clone())
        .collect();
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot write {}: {e}", dir.display()))?;
    let mut count = 0;
    let mut skipped = 0;
    let mut used = std::collections::HashSet::new();
    for part in &parts {
        let Some(part) = part else {
            skipped += 1;
            continue;
        };
        let base =
            safe_name(part).ok_or_else(|| format!("{part}: refusing to write unsafe file name"))?;
        let mut name = base.clone();
        let mut n = 2;
        while !used.insert(name.clone()) {
            name = numbered_name(&base, n);
            n += 1;
        }
        let path = dir.join(name);
        let bytes = doc
            .read_part(part)
            .map_err(|e| format!("{}: {e}", file.display()))?;
        std::fs::File::create_new(&path)
            .and_then(|mut f| {
                use std::io::Write;
                f.write_all(&bytes)
            })
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    format!("{}: file exists, refusing to overwrite", path.display())
                } else {
                    format!("cannot write {}: {e}", path.display())
                }
            })?;
        count += 1;
    }
    let mut line = format!(
        "{}: wrote {count} {}",
        dir.display(),
        if count == 1 { "image" } else { "images" }
    );
    if skipped > 0 {
        line += &format!(
            ", skipped {skipped} linked {}",
            if skipped == 1 { "image" } else { "images" }
        );
    }
    println!("{line}");
    Ok(true)
}

/// True for a `SEQ` field of the table sequence, whatever the case of
/// its identifier: the writer numbers `SEQ Table` and `SEQ table` as
/// one sequence.
fn is_table_seq(field: &nebu_docx::Field) -> bool {
    field.kind == "SEQ"
        && field
            .code
            .split_whitespace()
            .nth(1)
            .is_some_and(|id| id.eq_ignore_ascii_case("Table"))
}

fn replace_table(input: &Path, output: &Path, target: &str, csv: &Path) -> Result<bool, String> {
    use nebu_docx::{BlockKind, Content, Locator, Place, WriteOptions, content};
    let mut doc = open(input)?;
    let at = |e: nebu_docx::Error| format!("{}: {e}", input.display());
    let blocks = doc.views().map_err(at)?.blocks().to_vec();
    // The label lives on the caption paragraph; the table follows it. The
    // bookmark alone is not enough: figures, headings and equations take
    // `_Ref_` bookmarks too. Only a `SEQ Table` caption names a table.
    let mark = format!("bookmark:_Ref_{target}");
    let label: Locator = mark.parse().map_err(|e: nebu_docx::Error| e.to_string())?;
    let caption = doc.views().map_err(at)?.locate(&label).map_err(at)?;
    let (caption_id, caption_index) = (caption.id, caption.index);
    let is_table_caption = doc
        .views()
        .map_err(at)?
        .fields()
        .iter()
        .any(|field| field.location.block.as_ref() == Some(&caption_id) && is_table_seq(field));
    let table = is_table_caption
        .then(|| blocks.get(caption_index + 1))
        .flatten()
        .filter(|block| block.kind == BlockKind::Table)
        .ok_or_else(|| format!("{}: no table labelled {target}", input.display()))?;
    let mut records = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_path(csv)
        .map_err(|e| format!("cannot read {}: {e}", csv.display()))?;
    let mut rows = Vec::new();
    for record in records.records() {
        let record = record.map_err(|e| format!("cannot read {}: {e}", csv.display()))?;
        rows.push(record.iter().map(str::to_string).collect::<Vec<_>>());
    }
    if rows.is_empty() {
        return Err(format!("cannot read {}: no rows", csv.display()));
    }
    let width = rows[0].len();
    for (i, row) in rows.iter().enumerate() {
        if row.len() != width {
            return Err(format!(
                "cannot read {}: row {} has {} cells, expected {width}",
                csv.display(),
                i + 1,
                row.len()
            ));
        }
    }
    let content = Content {
        blocks: vec![content::Block::Table(content::Table {
            rows: rows
                .iter()
                .map(|row| content::Row {
                    cells: row
                        .iter()
                        .map(|text| {
                            content::Cell::new(vec![content::Block::Paragraph {
                                style: None,
                                align: None,
                                content: vec![content::Inline::text(text)],
                            }])
                        })
                        .collect(),
                })
                .collect(),
            header_rows: 0,
            first_column: false,
            style: table.style.clone(),
            widths: None,
            caption: None,
            label: None,
        })],
        table_styles: Vec::new(),
    };
    let opts = WriteOptions::for_content(&content, None);
    doc.insert(Place::Replace(table.node), &content.blocks, &opts)
        .map_err(|e| format!("{}: {e}", input.display()))?;
    doc.save(output).map_err(|e| e.to_string())?;
    println!(
        "{}: replaced table {target} ({} × {})",
        output.display(),
        rows.len(),
        width
    );
    Ok(true)
}

fn replace_image(input: &Path, output: &Path, target: &str, file: &Path) -> Result<bool, String> {
    use nebu_docx::{BlockKind, Inline, Locator};
    let mut doc = open(input)?;
    let at = |e: nebu_docx::Error| format!("{}: {e}", input.display());
    // The label lives on the caption paragraph; the picture it numbers
    // stands in the paragraph before it. Only a `SEQ Figure` caption
    // names a picture.
    let mark = format!("bookmark:_Ref_{target}");
    let label: Locator = mark.parse().map_err(|e: nebu_docx::Error| e.to_string())?;
    let (para, drawing) = {
        let views = doc.views().map_err(at)?;
        let caption = views.locate(&label).map_err(at)?;
        let is_figure = views.fields().iter().any(|field| {
            field.kind == "SEQ"
                && field.location.block.as_ref() == Some(&caption.id)
                && field
                    .code
                    .split_whitespace()
                    .nth(1)
                    .is_some_and(|id| id.eq_ignore_ascii_case("Figure"))
        });
        let para = is_figure.then(|| caption.index.checked_sub(1)).flatten();
        let drawing = para
            .and_then(|i| views.blocks().get(i))
            .filter(|block| block.kind == BlockKind::Paragraph)
            .and_then(|block| {
                block.content.iter().find_map(|inline| match inline {
                    Inline::Drawing { image, .. } => Some(*image),
                    _ => None,
                })
            });
        (
            para.and_then(|i| views.blocks().get(i).map(|block| block.node)),
            drawing,
        )
    };
    let Some(n) = drawing.flatten() else {
        return Err(format!("{}: no picture labelled {target}", input.display()));
    };
    let (part, shared) = {
        let views = doc.views().map_err(at)?;
        let part = views
            .images()
            .get(n)
            .and_then(|image| image.part.clone())
            .ok_or_else(|| format!("{}: no embedded picture labelled {target}", input.display()))?;
        let shared = views
            .images()
            .iter()
            .filter(|image| image.part.as_deref() == Some(&part))
            .count();
        (part, shared)
    };
    if shared > 1 {
        return Err(format!(
            "{}: {part} is shared by {shared} pictures; replacing it would change them all",
            input.display()
        ));
    }
    // One drawing, one picture: an SVG with its fallback picture has two
    // references and Word would keep showing the SVG. VML pictures keep
    // theirs in `v:imagedata/@r:id`, like the view reader.
    if let Some(node) = para {
        const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
        const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        const VML: &str = "urn:schemas-microsoft-com:vml";
        let main = doc.main_part().to_string();
        let tree = doc.xml(&main).map_err(at)?;
        let mut refs = 0;
        for id in tree.descendants(node).map_err(at)? {
            let is_blip = tree.is(id, Some(A), "blip").map_err(at)?
                || tree
                    .name(id)
                    .map_err(at)?
                    .is_some_and(|name| name.local == "svgBlip");
            let is_vml = tree.is(id, Some(VML), "imagedata").map_err(at)?;
            let r_id = if is_vml { "id" } else { "embed" };
            if (is_blip || is_vml) && tree.attribute(id, Some(R), r_id).map_err(at)?.is_some() {
                refs += 1;
            }
        }
        if refs > 1 {
            return Err(format!(
                "{}: the figure labelled {target} has more than one picture; replacing it is not supported",
                input.display()
            ));
        }
    }
    let bytes = std::fs::read(file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    doc.replace_image(&part, bytes)
        .map_err(|e| format!("{}: {e}", input.display()))?;
    doc.save(output).map_err(|e| e.to_string())?;
    println!("{}: replaced image {target} ({part})", output.display());
    Ok(true)
}

/// Where a paragraph is, for a refusal that names it. `shared` tells
/// that its block holds more than one swept paragraph — the cells of
/// one table, or the paragraphs of one content control — so the
/// location also names the paragraph and two refusals there do not
/// read the same.
fn describe(paragraph: &nebu_docx::Paragraph, shared: bool) -> String {
    use nebu_docx::StoryKind;
    if paragraph.location.story == StoryKind::Main {
        return match (paragraph.location.block, shared) {
            (Some(b), true) => format!("{b} paragraph {}", paragraph.index),
            (Some(b), false) => b.to_string(),
            (None, _) => format!("#{}", paragraph.index),
        };
    }
    let story = match paragraph.location.story {
        StoryKind::Header => "header",
        StoryKind::Footer => "footer",
        StoryKind::Footnote => "footnote",
        StoryKind::Endnote => "endnote",
        StoryKind::TextBox => "text box",
        StoryKind::Comment | StoryKind::Main => "paragraph",
    };
    format!("{story} {}", paragraph.index)
}

/// How many swept paragraphs each body block holds. A block with more
/// than one gets per-paragraph locations, so refusals there stay
/// distinct even when the block is not a table.
fn block_counts(
    targets: &[nebu_docx::Paragraph],
) -> std::collections::HashMap<Option<nebu_docx::BlockId>, usize> {
    use nebu_docx::StoryKind;
    let mut counts = std::collections::HashMap::new();
    for p in targets {
        if p.location.story == StoryKind::Main {
            *counts.entry(p.location.block).or_default() += 1;
        }
    }
    counts
}

/// The obstruction an error names, without its sentence.
fn short(error: &nebu_docx::Error) -> String {
    let message = error.to_string();
    let what = message
        .strip_prefix("cannot replace text that contains ")
        .unwrap_or(&message);
    what.strip_prefix("an ")
        .or_else(|| what.strip_prefix("a "))
        .unwrap_or(what)
        .to_string()
}

/// A stable machine-readable refusal reason for `--json` reports.
/// Human prose keeps `short`; programs match on this: the obstruction
/// with spaces as dashes, or `foreign-revision` for another author's
/// pending change, or `other` for what the sweep never names.
fn refusal_kind(error: &nebu_docx::Error) -> String {
    if matches!(error, nebu_docx::Error::ForeignRevision { .. }) {
        return "foreign-revision".to_string();
    }
    let message = error.to_string();
    if let Some(what) = message.strip_prefix("cannot replace text that contains ") {
        let what = what
            .strip_prefix("an ")
            .or_else(|| what.strip_prefix("a "))
            .unwrap_or(what);
        return what.replace(' ', "-");
    }
    "other".to_string()
}

/// `1 occurrence` or `2 occurrences`.
fn count(word: &str, n: usize) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// Prints a machine report for programs; serialization of a report
/// built from strings and counts cannot fail in practice.
fn print_json(report: serde_json::Value) {
    println!(
        "{}",
        serde_json::to_string(&report).unwrap_or_else(|_| "{}".to_string())
    );
}

/// The machine report for a replace sweep: inputs echoed back, what
/// the sweep changed, and every refused paragraph with its reason.
/// Before a sweep produces results the counts are zero and nothing is
/// refused.
fn replace_report(
    find: &str,
    with: &str,
    block: Option<&str>,
    author: Option<&str>,
    occurrences: usize,
    paragraphs: usize,
    refused: &[(String, String)],
) -> serde_json::Value {
    serde_json::json!({
        "command": "replace",
        "find": find,
        "with": with,
        "block": block,
        "tracked_by": author,
        "occurrences": occurrences,
        "paragraphs": paragraphs,
        "refused": refused.iter().map(|(paragraph, reason)| {
            serde_json::json!({"paragraph": paragraph, "reason": reason})
        }).collect::<Vec<_>>(),
    })
}

fn replace_text(
    input: &Path,
    output: &Path,
    find: &str,
    with: &str,
    block: Option<&str>,
    author: Option<&str>,
    json: bool,
) -> Result<bool, String> {
    use nebu_docx::{StoryKind, revise};
    let rev = author.map(nebu_docx::Track::now);
    let rev = rev.as_ref();
    // With --json every invocation that reaches the handler reports,
    // even one that fails before the sweep: programs get one parseable
    // shape with the inputs echoed back and zero counts.
    let zeros = || replace_report(find, with, block, author, 0, 0, &[]);
    if let Err(e) = revise::validate(find, with, rev) {
        if json {
            print_json(zeros());
        }
        return Err(format!("{}: {e}", input.display()));
    }
    let mut doc = match open(input) {
        Ok(doc) => doc,
        Err(e) => {
            if json {
                print_json(zeros());
            }
            return Err(e);
        }
    };
    let at = |e: nebu_docx::Error| format!("{}: {e}", input.display());
    let (targets, _wanted) = match sweep_targets(&mut doc, input, block) {
        Ok(targets) => targets,
        Err(e) => {
            if json {
                print_json(zeros());
            }
            return Err(e);
        }
    };
    // Every refusal is collected before anything is reported, so one
    // message names them all; nothing is saved unless all can be. One
    // walk per story seeds every paragraph, so the sweep costs a story
    // walk and a part copy rather than both per paragraph. The counts
    // come from the initial snapshot, so locations stay stable across
    // the sweep's edits and restores.
    let counts = block_counts(&targets);
    let nodes: Vec<nebu_docx::xml::NodeId> = targets.iter().map(|p| p.node).collect();
    let report = match revise::replace_all(&mut doc, &nodes, find, with, rev).map_err(at) {
        Ok(report) => report,
        Err(e) => {
            if json {
                print_json(zeros());
            }
            return Err(e);
        }
    };
    let mut occurrences = 0usize;
    let mut changed = 0usize;
    let mut refused: Vec<(String, String)> = Vec::new();
    for (_, n) in report.replaced {
        occurrences += n;
        if n > 0 {
            changed += 1;
        }
    }
    for (node, error) in &report.refused {
        let paragraph = targets.iter().find(|p| p.node == *node);
        let shared = paragraph.is_some_and(|p| {
            p.location.story == StoryKind::Main
                && counts.get(&p.location.block).is_some_and(|&n| n > 1)
        });
        let where_ = paragraph
            .map(|p| describe(p, shared))
            .unwrap_or_else(|| "?".into());
        refused.push((where_, refusal_kind(error)));
    }
    if json {
        print_json(replace_report(
            find,
            with,
            block,
            author,
            occurrences,
            changed,
            &refused,
        ));
    }
    if !report.refused.is_empty() {
        let listed: Vec<String> = report
            .refused
            .iter()
            .zip(refused.iter())
            .map(|((_, error), (where_, _))| format!("{where_} ({})", short(error)))
            .collect();
        return Err(format!(
            "{}: refused {}: {}",
            input.display(),
            count("paragraph", listed.len()),
            listed.join(", ")
        ));
    }
    if occurrences == 0 {
        return Err(match block {
            Some(b) => format!("{}: no occurrences of {find:?} in {b}", input.display()),
            None => format!("{}: no occurrences of {find:?}", input.display()),
        });
    }
    doc.save(output).map_err(|e| e.to_string())?;
    if !json {
        let scope = block.map(|b| format!(" in {b}")).unwrap_or_default();
        let tracked = author
            .map(|a| format!(", tracked by {a}"))
            .unwrap_or_default();
        println!(
            "{}: replaced {find:?} with {with:?}{scope} ({} in {}{tracked})",
            output.display(),
            count("occurrence", occurrences),
            count("paragraph", changed),
        );
    }
    Ok(true)
}

/// Accepts or rejects tracked revisions and writes the result.
/// Prints how many records settled; settling nothing still succeeds,
/// so accepting an already clean document is a no-op.
fn settle_revisions(
    input: &Path,
    output: &Path,
    accept: bool,
    author: Option<&str>,
    json: bool,
) -> Result<bool, String> {
    use nebu_docx::revise;
    let verb = if accept { "accept" } else { "reject" };
    let past = if accept { "accepted" } else { "rejected" };
    // With --json every invocation reports, even one that fails before
    // settling: programs get one parseable shape with zero settled.
    let zeros = || {
        print_json(serde_json::json!({
            "command": verb,
            "author": author,
            "settled": 0,
        }))
    };
    let mut doc = match open(input) {
        Ok(doc) => doc,
        Err(e) => {
            if json {
                zeros();
            }
            return Err(e);
        }
    };
    let at = |e: nebu_docx::Error| format!("{}: {e}", input.display());
    let settled = match revise::settle(&mut doc, accept, author).map_err(at) {
        Ok(settled) => settled,
        Err(e) => {
            if json {
                zeros();
            }
            return Err(e);
        }
    };
    match doc.save(output).map_err(|e| e.to_string()) {
        Ok(()) => {}
        Err(e) => {
            // Nothing was saved, so the report says so.
            if json {
                zeros();
            }
            return Err(e);
        }
    }
    if json {
        print_json(serde_json::json!({
            "command": verb,
            "author": author,
            "settled": settled,
        }));
        return Ok(true);
    }
    if settled == 0 {
        println!("{}: no revisions to {verb}", output.display());
    } else {
        println!(
            "{}: {past} {}",
            output.display(),
            count("revision", settled),
        );
    }
    Ok(true)
}

/// The paragraphs a sweep covers: every story but comments, or the
/// block the locator names. Returns the paragraphs with the block id.
fn sweep_targets(
    doc: &mut Document,
    input: &Path,
    block: Option<&str>,
) -> Result<(Vec<nebu_docx::Paragraph>, Option<nebu_docx::BlockId>), String> {
    use nebu_docx::{BlockId, Locator, StoryKind};
    let at = |e: nebu_docx::Error| format!("{}: {e}", input.display());
    let wanted: Option<BlockId> = block
        .map(|l| {
            l.parse::<Locator>()
                .map_err(|e: nebu_docx::Error| format!("{}: {e}", input.display()))
        })
        .transpose()?
        .map(|locator| {
            doc.views()
                .map_err(at)?
                .locate(&locator)
                .map(|b| b.id)
                .map_err(at)
        })
        .transpose()?;
    let targets: Vec<nebu_docx::Paragraph> = doc
        .views()
        .map_err(at)?
        .paragraphs()
        .iter()
        .filter(|p| p.location.story != StoryKind::Comment)
        .filter(|p| wanted.is_none_or(|b| p.location.block == Some(b)))
        .cloned()
        .collect();
    Ok((targets, wanted))
}

/// The budget for one tracked replacement, in milliseconds, and the
/// factor past it that fails the run.
const REPLACE_BUDGET_MS: u64 = 20;
const BUDGET_FACTOR: u64 = 2;

/// Times a replacement without writing anything: the sweep reports its
/// wall time, and one single-paragraph replacement is timed on its own.
/// Fails when a single replacement costs more than twice the budget.
fn bench(
    input: &Path,
    find: &str,
    with: &str,
    author: Option<&str>,
    block: Option<&str>,
) -> Result<bool, String> {
    use nebu_docx::{StoryKind, revise};
    let rev = author.map(nebu_docx::Track::now);
    let rev = rev.as_ref();
    revise::validate(find, with, rev).map_err(|e| format!("{}: {e}", input.display()))?;
    let bytes =
        std::fs::read(input).map_err(|e| format!("cannot read {}: {e}", input.display()))?;
    let at = |e: nebu_docx::Error| format!("{}: {e}", input.display());
    // The whole sweep first, on its own document: refusals and empty
    // matches report exactly as `replace` reports them.
    let mut doc =
        Document::from_bytes(bytes.clone()).map_err(|e| format!("{}: {e}", input.display()))?;
    let (targets, _) = sweep_targets(&mut doc, input, block)?;
    let nodes: Vec<nebu_docx::xml::NodeId> = targets.iter().map(|p| p.node).collect();
    let tick = std::time::Instant::now();
    let report = revise::replace_all(&mut doc, &nodes, find, with, rev).map_err(at)?;
    let sweep = tick.elapsed();
    if !report.refused.is_empty() {
        let mut refused: Vec<String> = Vec::new();
        let counts = block_counts(&targets);
        for (node, error) in &report.refused {
            let paragraph = targets.iter().find(|p| p.node == *node);
            let shared = paragraph.is_some_and(|p| {
                p.location.story == StoryKind::Main
                    && counts.get(&p.location.block).is_some_and(|&n| n > 1)
            });
            let where_ = paragraph
                .map(|p| describe(p, shared))
                .unwrap_or_else(|| "?".into());
            refused.push(format!("{where_} ({})", short(error)));
        }
        return Err(format!(
            "{}: refused {}: {}",
            input.display(),
            count("paragraph", refused.len()),
            refused.join(", ")
        ));
    }
    let occurrences: usize = report.replaced.iter().map(|(_, n)| n).sum();
    if occurrences == 0 {
        return Err(match block {
            Some(b) => format!("{}: no occurrences of {find:?} in {b}", input.display()),
            None => format!("{}: no occurrences of {find:?}", input.display()),
        });
    }
    // One single-paragraph replacement from the sweep, timed on its own
    // in a fresh document: the budget item. Nodes do not survive a
    // reparse, so the paragraph is resolved by position — looked up in
    // the original targets by node, as the report groups by part and
    // omits refused paragraphs, so its own positions do not line up.
    let single_node = report
        .replaced
        .iter()
        .find(|(_, n)| *n > 0)
        .map(|(node, _)| *node)
        .expect("a replaced paragraph");
    let single_pos = targets
        .iter()
        .position(|p| p.node == single_node)
        .expect("a swept paragraph");
    let mut doc = Document::from_bytes(bytes).map_err(|e| format!("{}: {e}", input.display()))?;
    let (targets, _) = sweep_targets(&mut doc, input, block)?;
    let single = targets
        .get(single_pos)
        .map(|p| p.node)
        .expect("a replaced paragraph");
    let tick = std::time::Instant::now();
    let single_count =
        revise::replace_in_paragraph(&mut doc, single, find, with, rev).map_err(at)?;
    let single_elapsed = tick.elapsed();
    assert!(single_count > 0, "the timed replacement replaced nothing");
    let changed = report.replaced.iter().filter(|(_, n)| *n > 0).count();
    println!(
        "{}: bench {find:?} with {with:?} ({} in {}, sweep {:?}, single {:?} against a {:?} budget)",
        input.display(),
        count("occurrence", occurrences),
        count("paragraph", changed),
        sweep,
        single_elapsed,
        std::time::Duration::from_millis(REPLACE_BUDGET_MS),
    );
    Ok(single_elapsed <= std::time::Duration::from_millis(REPLACE_BUDGET_MS * BUDGET_FACTOR))
}

/// The file name for a package part: its last segment, when that is a
/// single safe file name on the host. The package layer already refuses
/// `.` and `..` segments, backslashes and control characters at open;
/// colons stay possible there and would misbehave on Windows, where a
/// drive-prefixed name makes `Path::join` discard the output directory.
/// Windows also reserves device names with or without an extension and
/// normalizes trailing spaces and dots, so those are refused too.
fn safe_name(part: &str) -> Option<String> {
    let base = part.rsplit('/').next()?;
    if base.is_empty() || base == "." || base == ".." {
        return None;
    }
    if base.contains(['/', '\\', ':', '\0']) {
        return None;
    }
    if base.ends_with(' ') || base.ends_with('.') {
        return None;
    }
    let stem = base.split('.').next().unwrap_or(base);
    // Windows ignores spaces before the extension when matching.
    let stem = stem.trim_end_matches(' ');
    if is_windows_device_name(stem) {
        return None;
    }
    Some(base.to_string())
}

/// True for the basenames Windows reserves, with or without an
/// extension, compared without case. That includes the superscript
/// `COM¹`–`COM³` and `LPT¹`–`LPT³`, which `to_ascii_uppercase` leaves
/// intact for an exact match.
fn is_windows_device_name(stem: &str) -> bool {
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "COM¹"
            | "COM²"
            | "COM³"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
            | "LPT¹"
            | "LPT²"
            | "LPT³"
    )
}

/// A distinct file name with the same extension: `photo-2.png` for the
/// second `photo.png`.
fn numbered_name(base: &str, n: u32) -> String {
    match base.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
            format!("{stem}-{n}.{ext}")
        }
        _ => format!("{base}-{n}"),
    }
}

fn compare_cmd(
    old_path: &Path,
    new_path: &Path,
    output: &Path,
    author: Option<&str>,
    date: Option<&str>,
    json: bool,
) -> Result<bool, String> {
    use nebu_docx::{CompareOptions, Track};
    let old_doc = open(old_path)?;
    let new_doc = open(new_path)?;
    let author_name = author.unwrap_or("tabellion");
    let track = match date {
        Some(d) => Track {
            author: author_name.to_string(),
            date: d.to_string(),
        },
        None => Track::now(author_name),
    };
    let opts = CompareOptions { track };
    let (out_doc, report) =
        nebu_docx::compare(&old_doc, &new_doc, &opts).map_err(|e| e.to_string())?;
    out_doc.save(output).map_err(|e| e.to_string())?;
    if json {
        let out = serde_json::json!({
            "output": output.display().to_string(),
            "author": author_name,
            "blocks_unchanged": report.blocks_unchanged,
            "blocks_changed": report.blocks_changed,
            "blocks_inserted": report.blocks_inserted,
            "blocks_deleted": report.blocks_deleted,
            "format_changes": report.format_changes,
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap());
    } else {
        println!(
            "{}: {} unchanged, {} changed, {} inserted, {} deleted, {} format {}",
            output.display(),
            report.blocks_unchanged,
            report.blocks_changed,
            report.blocks_inserted,
            report.blocks_deleted,
            report.format_changes,
            if report.format_changes == 1 {
                "change"
            } else {
                "changes"
            }
        );
    }
    Ok(true)
}

fn roundtrip(input: &Path, output: &Path) -> Result<bool, String> {
    let before =
        std::fs::read(input).map_err(|e| format!("cannot read {}: {e}", input.display()))?;
    let doc =
        Document::from_bytes(before.clone()).map_err(|e| format!("{}: {e}", input.display()))?;
    doc.save(output).map_err(|e| e.to_string())?;
    let after =
        std::fs::read(output).map_err(|e| format!("cannot read {}: {e}", output.display()))?;
    if after == before {
        println!(
            "{}: identical to {}, all {} bytes",
            output.display(),
            input.display(),
            before.len()
        );
        return Ok(true);
    }
    let at = before
        .iter()
        .zip(&after)
        .take_while(|(a, b)| a == b)
        .count();
    println!(
        "{}: differs from {} from byte {at} on ({} bytes before, {} after)",
        output.display(),
        input.display(),
        before.len(),
        after.len()
    );
    Ok(false)
}

fn main() -> ExitCode {
    // The engine does not panic on any input; should a bug make it panic
    // all the same, say so in one line.
    std::panic::set_hook(Box::new(|info| {
        let place = info
            .location()
            .map(|l| format!(" at {}:{}", l.file(), l.line()))
            .unwrap_or_default();
        eprintln!("tabellion: internal error{place}; please report it");
    }));
    let matches = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    let fill_slot_indices: Vec<(usize, bool)> = matches
        .subcommand_matches("fill")
        .map(|sub| {
            let mut v = Vec::new();
            if let Some(indices) = sub.indices_of("typst") {
                for idx in indices {
                    v.push((idx, true));
                }
            }
            if let Some(indices) = sub.indices_of("content") {
                for idx in indices {
                    v.push((idx, false));
                }
            }
            v.sort_by_key(|(idx, _)| *idx);
            v
        })
        .unwrap_or_default();
    if let Command::Inspect {
        view: None,
        json: true,
        ..
    } = &cli.command
    {
        Cli::command()
            .error(
                clap::error::ErrorKind::MissingRequiredArgument,
                "--json prints one view; name it, for example `inspect FILE blocks --json`",
            )
            .exit();
    }
    let run = || -> Result<bool, String> {
        match &cli.command {
            Command::Inspect { file, view, json } => inspect::run(file, *view, *json).map(|_| true),
            Command::Text {
                file,
                revisions,
                headers_footers,
                notes,
                comments,
                no_text_boxes,
            } => {
                let options = TextOptions {
                    revisions: match revisions {
                        RevisionView::Accepted => Revisions::Accepted,
                        RevisionView::Rejected => Revisions::Rejected,
                        RevisionView::Current => Revisions::Current,
                    },
                    headers_footers: *headers_footers,
                    notes: *notes,
                    comments: *comments,
                    text_boxes: !*no_text_boxes,
                };
                text(file, &options).map(|_| true)
            }
            Command::Roundtrip { input, output } => roundtrip(input, output),
            Command::Fields { input, output } => fields(input, output),
            Command::Images { file, dir } => images(file, dir),
            Command::Tables { file, dir, format } => tables(file, dir, *format),
            Command::Bench {
                input,
                find,
                with,
                author,
                block,
            } => bench(input, find, with, author.as_deref(), block.as_deref()),
            Command::Image {
                input,
                output,
                target,
                file,
            } => replace_image(input, output, target, file),
            Command::Table {
                input,
                output,
                target,
                csv,
            } => replace_table(input, output, target, csv),
            Command::Replace {
                input,
                output,
                find,
                with,
                block,
                author,
                json,
            } => replace_text(
                input,
                output,
                find,
                with,
                block.as_deref(),
                author.as_deref(),
                *json,
            ),
            Command::Accept {
                input,
                output,
                author,
                json,
            } => settle_revisions(input, output, true, author.as_deref(), *json),
            Command::Reject {
                input,
                output,
                author,
                json,
            } => settle_revisions(input, output, false, author.as_deref(), *json),
            Command::Insert {
                input,
                output,
                content,
                typst,
                before,
                after,
                replace,
                at,
                author,
                timeout,
                max_memory,
            } => insert(InsertArgs {
                input,
                output,
                content: content.as_deref(),
                typst: typst.as_deref(),
                before,
                after,
                replace,
                at,
                author,
                bounds: bounded::Bounds {
                    timeout: match timeout {
                        Some(t) if !(t.is_finite() && *t > 0.0) => {
                            return Err("--timeout takes a number of seconds above 0".into());
                        }
                        Some(t) => Some(std::time::Duration::from_secs_f64(*t)),
                        None => None,
                    },
                    max_memory_mb: *max_memory,
                },
            }),
            Command::EvalTypst { file, max_memory } => bounded::child(file, *max_memory),
            Command::Fill {
                input,
                output,
                pack,
                set,
                at,
                typst,
                content,
                author,
                track,
                allow_protected,
                strict,
                timeout,
                max_memory,
                json,
            } => {
                let mut ordered_sources: Vec<pack_cli::SlotSource> = Vec::new();
                let mut t_iter = typst.iter();
                let mut c_iter = content.iter();
                for &(_, is_typst) in &fill_slot_indices {
                    if is_typst {
                        if let Some(p) = t_iter.next() {
                            ordered_sources.push(pack_cli::SlotSource::Typst(p.clone()));
                        }
                    } else if let Some(p) = c_iter.next() {
                        ordered_sources.push(pack_cli::SlotSource::Content(p.clone()));
                    }
                }
                if at.len() != ordered_sources.len() {
                    return Err(format!(
                        "fill received {} --at {} but {} --typst/--content {}",
                        at.len(),
                        if at.len() == 1 { "slot" } else { "slots" },
                        ordered_sources.len(),
                        if ordered_sources.len() == 1 {
                            "file"
                        } else {
                            "files"
                        }
                    ));
                }
                let slots = at.iter().cloned().zip(ordered_sources).collect();
                pack_cli::fill(pack_cli::FillArgs {
                    input,
                    output,
                    pack: pack.as_deref(),
                    set,
                    slots,
                    author: author.as_deref(),
                    track: *track,
                    allow_protected: *allow_protected,
                    strict: *strict,
                    json: *json,
                    bounds: bounded::Bounds {
                        timeout: match timeout {
                            Some(t) if !(t.is_finite() && *t > 0.0) => {
                                return Err("--timeout takes a number of seconds above 0".into());
                            }
                            Some(t) => Some(std::time::Duration::from_secs_f64(*t)),
                            None => None,
                        },
                        max_memory_mb: *max_memory,
                    },
                })
            }
            Command::Compare {
                old,
                new,
                output,
                author,
                date,
                json,
            } => compare_cmd(old, new, output, author.as_deref(), date.as_deref(), *json),
            Command::Apply {
                input,
                ops,
                output,
                pack,
                json,
            } => pack_cli::apply_cmd(input, ops, output, pack.as_deref(), *json),
            Command::Convert {
                input,
                output,
                template,
                source,
                pack,
                revisions,
                author,
                from,
                to,
                timeout,
                max_memory,
                json,
            } => {
                let bounds = bounded::Bounds {
                    timeout: match timeout {
                        Some(t) if !(t.is_finite() && *t > 0.0) => {
                            return Err("--timeout takes a number of seconds above 0".into());
                        }
                        Some(t) => Some(std::time::Duration::from_secs_f64(*t)),
                        None => None,
                    },
                    max_memory_mb: *max_memory,
                };
                convert_cli::run(convert_cli::ConvertArgs {
                    input,
                    output,
                    template: template.as_deref(),
                    source: source.as_deref(),
                    pack: pack.as_deref(),
                    revisions: match revisions {
                        RevisionView::Accepted => Revisions::Accepted,
                        RevisionView::Rejected => Revisions::Rejected,
                        RevisionView::Current => Revisions::Current,
                    },
                    author: author.as_deref(),
                    from: *from,
                    to: *to,
                    bounds,
                    json: *json,
                })
            }
        }
    };
    match std::panic::catch_unwind(run) {
        Ok(Ok(true)) => ExitCode::SUCCESS,
        Ok(Ok(false)) => ExitCode::from(DIFFERS),
        Ok(Err(e)) => {
            eprintln!("tabellion: {e}");
            ExitCode::from(bounded::EXIT.load(std::sync::atomic::Ordering::Relaxed))
        }
        Err(_) => ExitCode::from(INTERNAL),
    }
}

#[cfg(test)]
mod tests {
    use super::{block_counts, describe, numbered_name, safe_name};
    use std::collections::HashSet;

    /// Paragraphs for location tests, with nodes from a parsed tree.
    /// Two share one block without cells, as a content control holds
    /// them; the third stands alone.
    fn located() -> Vec<nebu_docx::Paragraph> {
        use nebu_docx::{BlockId, Location, Paragraph, StoryKind};
        let tree = nebu_docx::xml::Tree::parse("<p/>").unwrap();
        let node = tree.root_element();
        let para = |index: usize, block: Option<BlockId>| Paragraph {
            index,
            location: Location {
                story: StoryKind::Main,
                part: "word/document.xml".into(),
                block,
            },
            cell: None,
            style: None,
            style_name: None,
            numbering: None,
            list: None,
            text: String::new(),
            content: vec![],
            node,
        };
        let shared = Some(BlockId::Index(4));
        vec![
            para(3, shared),
            para(7, shared),
            para(9, Some(BlockId::Paragraph(1))),
        ]
    }

    #[test]
    fn shared_blocks_name_each_paragraph() {
        let targets = located();
        let counts = block_counts(&targets);
        let shared =
            |p: &nebu_docx::Paragraph| counts.get(&p.location.block).is_some_and(|&n| n > 1);
        assert_eq!(describe(&targets[0], shared(&targets[0])), "#4 paragraph 3");
        assert_eq!(describe(&targets[1], shared(&targets[1])), "#4 paragraph 7");
        assert_eq!(describe(&targets[2], shared(&targets[2])), "p:00000001");
    }

    #[test]
    fn file_names_stay_in_the_output_directory() {
        assert_eq!(
            safe_name("word/media/image1.png").as_deref(),
            Some("image1.png")
        );
        assert_eq!(safe_name("image.png").as_deref(), Some("image.png"));
        assert_eq!(safe_name("a/b").as_deref(), Some("b"));
        assert_eq!(safe_name("COM10.png").as_deref(), Some("COM10.png"));
        assert_eq!(safe_name("LPT10.png").as_deref(), Some("LPT10.png"));
        assert_eq!(safe_name("console.png").as_deref(), Some("console.png"));
        assert_eq!(safe_name(".NUL").as_deref(), Some(".NUL"));
        for bad in [
            "",
            "word/media/",
            ".",
            "..",
            "word/media/a:b.png",
            "a\\b.png",
            "photo.png ",
            "photo.",
            "NUL.png",
            "com1.png",
            "LPT9.dat",
            "com¹.png",
            "LPT³.dat",
            "NUL .png",
        ] {
            assert_eq!(safe_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn repeated_names_gain_a_number_before_the_extension() {
        assert_eq!(numbered_name("image1.png", 2), "image1-2.png");
        assert_eq!(numbered_name("no-ext", 3), "no-ext-3");
        assert_eq!(numbered_name(".png", 2), ".png-2");
        // The loop from `images`: first use keeps the base name.
        let mut used = HashSet::new();
        let mut next = |base: &str| {
            let mut name = base.to_string();
            let mut n = 2;
            while !used.insert(name.clone()) {
                name = numbered_name(base, n);
                n += 1;
            }
            name
        };
        assert_eq!(next("image1.png"), "image1.png");
        assert_eq!(next("image1.png"), "image1-2.png");
        assert_eq!(next("image1.png"), "image1-3.png");
    }
}

#[cfg(test)]
mod seq_tests {
    use super::is_table_seq;

    fn field(code: &str) -> nebu_docx::Field {
        let kind = code
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        nebu_docx::Field {
            index: 0,
            kind,
            code: code.to_string(),
            result: String::new(),
            simple: true,
            parent: None,
            location: nebu_docx::Location {
                story: nebu_docx::StoryKind::Main,
                part: String::new(),
                block: None,
            },
        }
    }

    #[test]
    fn table_sequences_match_in_any_case() {
        for code in [
            "SEQ Table",
            "SEQ Table \\* ARABIC",
            "SEQ Table \\c",
            "SEQ table",
            "seq table",
        ] {
            assert!(is_table_seq(&field(code)), "{code}");
        }
        for code in ["SEQ", "SEQ Figure", "REF _Ref_tab-sites \\h", "SEQ Tables"] {
            assert!(!is_table_seq(&field(code)), "{code}");
        }
    }
}
