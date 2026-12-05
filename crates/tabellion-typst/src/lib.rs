//! Typst as content for Word documents.
//!
//! The source is evaluated and realised with Typst's own crates, so code,
//! imports, `let` bindings, set rules and show rules all apply, and the
//! result is mapped to the content model that
//! [`Document::insert`](nebu_docx::Document::insert) writes. Realisation
//! runs without Typst's built-in show rules: a heading reaches the mapping
//! as a heading, a table as a table, a footnote as a footnote, after the
//! document's own show rules have run. Tables are read from the grid
//! Typst resolves for them, so cells stand where Typst puts them.
//!
//! What has a Word form maps to it (see DESIGN.md, "Typst as an authoring
//! path"). What loses no text when Word's styles take over, such as
//! vertical spacing, is left out with a [`Warning`]. Anything else is an
//! [`Error::Unsupported`] that names the construct and its place in the
//! source; text is never dropped silently.
//!
//! Table styles come from the `tabellion` Typst package, which the world
//! has built in as `@local/tabellion:0.1.0`: `table-style` makes one and
//! `styled-table` draws a table in it. [`table_style`] reads a style
//! bound in the source.

use std::path::{Path, PathBuf};

use comemo::Track;
use nebu_docx::content::{Content, ContentLimits, TableStyleDef};
use typst_library::World;
use typst_library::diag::{Severity, SourceDiagnostic};
use typst_library::engine::{Engine, Route, Sink, Traced};
use typst_library::foundations::{Module, StyleChain, Value};
use typst_library::introspection::{EmptyIntrospector, Introspector, Locator, SplitLocator};
use typst_library::routines::Arenas;
use typst_syntax::{DiagSpan, DiagSpanKind, FileId, Span};
use typst_utils::Protected;

mod map;
mod math;
pub mod memory;
mod style;
mod table;
mod world;

pub use world::{PACKAGE_MANIFEST, PACKAGE_SOURCE, package_spec};

use world::DocWorld;

/// What one evaluation may read and make.
///
/// Typst source is a program, evaluated in the caller's process. These
/// bound what it can read and what the mapping builds from it; Typst's
/// own limits on loop iterations and call depth apply as well. Time and
/// memory are not bounded here (see DESIGN.md, "What bounds an
/// evaluation"): the command line's `--timeout` and `--max-memory` run the
/// evaluation in a child process for that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// The size of one file the source reads: an imported or included
    /// source, an image, a data file. 64 MiB.
    pub max_file_bytes: u64,
    /// How many files one evaluation reads. 1,000.
    pub max_files: usize,
    /// The content the mapping makes, counted while it maps: blocks,
    /// inlines, list items, rows and cells against `max_items`, the bytes
    /// of text against `max_bytes`, and nesting against `max_depth`, the
    /// same limits the writer holds content to.
    pub content: ContentLimits,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            max_file_bytes: 64 << 20,
            max_files: 1_000,
            content: ContentLimits::default(),
        }
    }
}

/// Typst source to read: its text, and where the files it names are.
///
/// Files are read only under the root, and only through one function that
/// opens them relative to a handle on the root directory: a path with `..`
/// past the root, or a symbolic link that leads out of it, is refused. An
/// absolute path in the source, as Typst defines it, starts at the root.
/// Packages other than the built-in `@local/tabellion` are read only from
/// a directory the caller names with [`Input::with_packages`]; nothing is
/// downloaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    text: String,
    name: Option<String>,
    root: Option<PathBuf>,
    packages: Option<PathBuf>,
    limits: Limits,
}

impl Input {
    /// Source given as text. It reads no file: an `image` or an `import`
    /// of a file is an error.
    pub fn text(text: impl Into<String>) -> Input {
        Input {
            text: text.into(),
            name: None,
            root: None,
            packages: None,
            limits: Limits::default(),
        }
    }

    /// Source given as text whose files are found under `root`.
    pub fn text_in(text: impl Into<String>, root: impl Into<PathBuf>) -> Input {
        Input {
            root: Some(root.into()),
            ..Input::text(text)
        }
    }

    /// A file. The files it names are found next to it, and under its
    /// directory only. The file itself is held to
    /// [`Limits::max_file_bytes`] of the default limits.
    pub fn file(path: impl AsRef<Path>) -> Result<Input, Error> {
        let path = path.as_ref();
        let io = |message: String| Error::Io {
            path: path.to_path_buf(),
            message,
        };
        let max = Limits::default().max_file_bytes;
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|f| {
                std::io::Read::read_to_end(&mut std::io::Read::take(f, max + 1), &mut bytes)
            })
            .map_err(|e| io(e.to_string()))?;
        if bytes.len() as u64 > max {
            return Err(io(format!(
                "it is larger than {max} bytes, the limit for one file (Limits::max_file_bytes)"
            )));
        }
        let text = String::from_utf8(bytes).map_err(|_| io("it is not UTF-8".into()))?;
        let root = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "main.typ".into());
        Ok(Input {
            name: Some(name),
            root: Some(root),
            ..Input::text(text)
        })
    }

    /// Reads packages from `dir`, laid out as Typst lays out its local
    /// and cached packages: `dir/<namespace>/<name>/<version>/`. Without
    /// it, which is the default, an import of any package other than
    /// `@local/tabellion` is an error. Packages are never downloaded; to
    /// use one from Typst's registry, point this at the directory where
    /// Typst keeps its downloads, such as `~/.cache/typst/packages`.
    pub fn with_packages(mut self, dir: impl Into<PathBuf>) -> Input {
        self.packages = Some(dir.into());
        self
    }

    /// Other limits than [`Limits::default`].
    pub fn with_limits(mut self, limits: Limits) -> Input {
        self.limits = limits;
        self
    }
}

/// Where in the source something stands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Place {
    /// The file, or `None` for source given as text.
    pub file: Option<String>,
    /// The line, from 1; 0 if unknown.
    pub line: usize,
    /// The column in characters, from 1; 0 if unknown.
    pub column: usize,
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.file, self.line) {
            (Some(file), 0) => write!(f, "{file}"),
            (Some(file), line) => write!(f, "{file}:{line}:{}", self.column),
            (None, 0) => write!(f, "the Typst source"),
            (None, line) => write!(f, "line {line}, column {}", self.column),
        }
    }
}

/// What is wrong with Typst source.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The source file cannot be read.
    #[error("cannot read {path}: {message}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        message: String,
    },
    /// Typst reports an error: the source does not parse, or evaluating it
    /// fails.
    #[error("{place}: {message}")]
    Typst {
        /// Where.
        place: Place,
        /// Typst's message, with its hints.
        message: String,
    },
    /// A construct that has no Word form.
    #[error("{place}: {what} has no Word form")]
    Unsupported {
        /// Where.
        place: Place,
        /// What it is, such as "`grid`".
        what: String,
    },
    /// A table style that cannot be read.
    #[error("{0}")]
    Style(String),
    /// The source reaches one of the [`Limits`].
    #[error("{place}: {message}")]
    Limit {
        /// Where.
        place: Place,
        /// Which limit, and its name.
        message: String,
    },
}

/// Something the mapping left to Word or approximated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    /// Where.
    pub place: Place,
    /// What happened.
    pub message: String,
}

impl std::fmt::Display for Warning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.place, self.message)
    }
}

/// Typst mapped to content.
#[derive(Debug, Clone, PartialEq)]
pub struct Converted {
    /// The blocks, and the table styles that `styled-table` named.
    pub content: Content,
    /// What was left to Word or approximated.
    pub warnings: Vec<Warning>,
}

/// Reads Typst source as content.
pub fn convert(input: &Input) -> Result<Converted, Error> {
    with_engine(input, |cx, module| {
        let content = cx.arenas.content.alloc(module.clone().content());
        let mut mapper = map::Mapper::new(cx);
        let blocks = mapper.document(content)?;
        Ok(Converted {
            content: Content {
                blocks,
                table_styles: mapper.table_styles,
            },
            warnings: mapper.warnings,
        })
    })
}

/// Reads the table style bound to `name` in the source: a dictionary as
/// `table-style` of the `tabellion` package makes it, or written by hand
/// with the same keys.
pub fn table_style(input: &Input, name: &str) -> Result<TableStyleDef, Error> {
    with_engine(input, |cx, module| {
        let scope = module.scope();
        let Some(binding) = scope.get(name) else {
            let mut names: Vec<String> = scope
                .iter()
                .filter(|(_, b)| matches!(b.read(), Value::Dict(_)))
                .map(|(n, _)| n.to_string())
                .collect();
            names.sort();
            return Err(Error::Style(format!(
                "the Typst source binds no table style {name:?}; its dictionaries are: {}",
                if names.is_empty() {
                    "none".to_string()
                } else {
                    names.join(", ")
                }
            )));
        };
        style::from_value(binding.read(), cx.styles)
            .map_err(|e| Error::Style(format!("the table style {name:?}: {e}")))
    })
}

/// What the mapping works with: the world for places, the engine and the
/// arenas for realisation, and the base styles.
pub(crate) struct Cx<'a, 'e> {
    pub(crate) world: &'a DocWorld,
    pub(crate) engine: &'a mut Engine<'e>,
    pub(crate) arenas: &'a Arenas,
    pub(crate) locator: SplitLocator<'a>,
    pub(crate) styles: StyleChain<'a>,
}

impl Cx<'_, '_> {
    /// The place a span stands for.
    pub(crate) fn place(&self, span: Span) -> Place {
        place_of_span(self.world, span)
    }
}

fn file_name(world: &DocWorld, id: FileId) -> Option<String> {
    if id == world.main() {
        return world.name().map(str::to_string);
    }
    let rooted = id.get();
    Some(match rooted.root() {
        typst_syntax::VirtualRoot::Package(spec) => {
            format!("{spec}/{}", rooted.vpath().get_without_slash())
        }
        typst_syntax::VirtualRoot::Project => rooted.vpath().get_without_slash().to_string(),
    })
}

fn place_at(world: &DocWorld, id: FileId, start: Option<usize>) -> Place {
    let file = file_name(world, id);
    let (line, column) = start
        .and_then(|at| {
            let source = world.source(id).ok()?;
            source.lines().byte_to_line_column(at)
        })
        .map(|(l, c)| (l + 1, c + 1))
        .unwrap_or((0, 0));
    Place { file, line, column }
}

fn place_of_span(world: &DocWorld, span: Span) -> Place {
    let Some(id) = span.id() else {
        return Place::default();
    };
    let start = world
        .source(id)
        .ok()
        .and_then(|s| s.find(span).map(|n| n.range().start));
    place_at(world, id, start)
}

fn place_of_diag(world: &DocWorld, span: DiagSpan) -> Place {
    match span.get() {
        DiagSpanKind::Detached => Place::default(),
        DiagSpanKind::Number { id, num, sub_range } => {
            let start = world
                .source(id)
                .ok()
                .and_then(|s| s.range(num, sub_range).map(|r| r.start));
            place_at(world, id, start)
        }
        DiagSpanKind::Range { id, range } => place_at(world, id, Some(range.start)),
    }
}

/// Evaluates the source and hands the module and an engine to `f`.
fn with_engine<T>(
    input: &Input,
    f: impl FnOnce(&mut Cx, &Module) -> Result<T, Error>,
) -> Result<T, Error> {
    let world = DocWorld::new(
        input.text.clone(),
        input.name.as_deref(),
        input.root.as_deref(),
        input.packages.as_deref(),
        input.limits.clone(),
    );
    let result = run(&world, f);
    // Typst memoises across calls; keep a long R session from growing.
    comemo::evict(10);
    result
}

fn run<T>(
    world: &DocWorld,
    f: impl FnOnce(&mut Cx, &Module) -> Result<T, Error>,
) -> Result<T, Error> {
    let w: &dyn World = world;
    let traced = Traced::default();
    let mut sink = Sink::new();
    let library = w.library();
    let module = typst_eval::eval(
        w.track(),
        library,
        traced.track(),
        sink.track_mut(),
        Route::default().track(),
        world.main_source(),
    )
    .map_err(|errors| diagnostic_error(world, &errors))?;
    let introspector = EmptyIntrospector;
    let mut subsink = Sink::new();
    let out = {
        let mut engine = Engine {
            library,
            world: w.track(),
            introspector: Protected::new((&introspector as &dyn Introspector).track()),
            traced: traced.track(),
            sink: subsink.track_mut(),
            route: Route::default(),
        };
        let arenas = Arenas::default();
        let mut cx = Cx {
            world,
            engine: &mut engine,
            arenas: &arenas,
            locator: Locator::root().split(),
            styles: StyleChain::new(&library.styles),
        };
        f(&mut cx, &module)?
    };
    let delayed = subsink.delayed();
    if !delayed.is_empty() {
        return Err(diagnostic_error(world, &delayed));
    }
    Ok(out)
}

/// The first error Typst reports, at its place in the source.
pub(crate) fn diagnostic_error(world: &DocWorld, errors: &[SourceDiagnostic]) -> Error {
    let Some(first) = errors
        .iter()
        .find(|d| d.severity == Severity::Error)
        .or(errors.first())
    else {
        return Error::Typst {
            place: Place::default(),
            message: "Typst failed without a message".into(),
        };
    };
    let mut place = place_of_diag(world, first.span);
    // An error inside the package or a function of the source's own points
    // to the call in the main file when the trace has one.
    let main = world.name().map(str::to_string);
    if place.line == 0 || place.file != main {
        for point in first.trace.iter().rev() {
            let p = place_of_span(world, point.span);
            if p.line > 0 && p.file == main {
                place = p;
                break;
            }
        }
    }
    let mut message = first.message.to_string();
    for hint in &first.hints {
        message.push_str("; hint: ");
        message.push_str(&hint.v);
    }
    Error::Typst { place, message }
}

#[cfg(test)]
mod tests;
