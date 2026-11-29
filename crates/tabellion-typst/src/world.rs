//! The Typst world the mapping evaluates in: one main source, files
//! under a root directory, and the `tabellion` package built in.
//!
//! There are no fonts. Evaluation and realisation need none; only
//! layout does, and the mapping never lays content out.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use typst_library::diag::{FileError, FileResult, PackageError};
use typst_library::foundations::{Bytes, Content, Datetime, Duration};
use typst_library::layout::Frame;
use typst_library::routines::Routines;
use typst_library::text::{Font, FontBook};
use typst_library::{Library, LibraryBuilder, World};
use typst_syntax::package::{PackageSpec, PackageVersion};
use typst_syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst_utils::LazyHash;

/// The Typst side of the tabellion package: `table-style` and
/// `styled-table`.
pub const PACKAGE_SOURCE: &str = include_str!("../typst/tabellion/lib.typ");
/// Its manifest, for a copy in a local package directory.
pub const PACKAGE_MANIFEST: &str = include_str!("../typst/tabellion/typst.toml");

/// The routines of the standard library, without the built-in show
/// rules: realisation then applies only the document's own show rules
/// and hands the elements over whole, a heading as a heading and a
/// table as a table, for the mapping to read.
static ROUTINES: LazyLock<Routines> = LazyLock::new(|| Routines {
    rules: typst_library::foundations::NativeRuleMap::new,
    eval_string: typst_eval::eval_string,
    eval_closure: typst_eval::eval_closure,
    realize: typst_realize::realize,
    layout_frame: no_layout,
    html_module: typst_html::module,
    html_mathml_body: |_, _| None,
    html_span_filled: |content, _| content,
});

/// Layout needs fonts and pages, which Word supplies.
fn no_layout(
    _: &mut typst_library::engine::Engine,
    content: &Content,
    _: typst_library::introspection::Locator,
    _: typst_library::foundations::StyleChain,
    _: typst_library::layout::Region,
) -> typst_library::diag::SourceResult<Frame> {
    typst_library::diag::bail!(content.span(), "this needs a page layout, which Word does")
}

static LIBRARY: LazyLock<LazyHash<Library>> =
    LazyLock::new(|| LazyHash::new(LibraryBuilder::from_routines(&ROUTINES).build()));

static BOOK: LazyLock<LazyHash<FontBook>> = LazyLock::new(|| LazyHash::new(FontBook::new()));

/// The package spec of the built-in package, `@local/tabellion:0.1.0`.
pub fn package_spec() -> PackageSpec {
    PackageSpec {
        namespace: "local".into(),
        name: "tabellion".into(),
        version: PackageVersion {
            major: 0,
            minor: 1,
            patch: 0,
        },
    }
}

/// One evaluation: the main source and where its files are.
pub(crate) struct DocWorld {
    main: Source,
    name: Option<String>,
    root: Option<PathBuf>,
}

impl DocWorld {
    /// A world whose main file holds `text`. `name` is the main file's
    /// path under the root, for messages and relative paths.
    pub(crate) fn new(text: String, name: Option<&str>, root: Option<PathBuf>) -> DocWorld {
        let vpath = name
            .and_then(|n| VirtualPath::new(n).ok())
            .unwrap_or_else(|| {
                VirtualPath::new("main.typ").expect("a plain file name is a virtual path")
            });
        let id = RootedPath::new(VirtualRoot::Project, vpath).intern();
        DocWorld {
            main: Source::new(id, text),
            name: name.map(str::to_string),
            root,
        }
    }

    /// The main file's name, or `None` for source given as text.
    pub(crate) fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub(crate) fn main_source(&self) -> &Source {
        &self.main
    }

    fn path_of(&self, id: FileId) -> FileResult<PathBuf> {
        let rooted = id.get();
        let Some(root) = &self.root else {
            return Err(FileError::Other(Some(
                "this Typst source reads no files; give it as a file to read files next to it"
                    .into(),
            )));
        };
        rooted.vpath().realize(root).map_err(FileError::Realize)
    }

    fn package_file(&self, spec: &PackageSpec, vpath: &VirtualPath) -> FileResult<String> {
        if *spec != package_spec() {
            return Err(FileError::Package(PackageError::NotFound(spec.clone())));
        }
        match vpath.get_without_slash() {
            "lib.typ" => Ok(PACKAGE_SOURCE.to_string()),
            "typst.toml" => Ok(PACKAGE_MANIFEST.to_string()),
            _ => Err(FileError::NotFound(
                Path::new(vpath.get_without_slash()).into(),
            )),
        }
    }

    fn read(&self, id: FileId) -> FileResult<Vec<u8>> {
        let rooted = id.get();
        if let VirtualRoot::Package(spec) = rooted.root() {
            return self
                .package_file(spec, rooted.vpath())
                .map(String::into_bytes);
        }
        let path = self.path_of(id)?;
        if path.is_dir() {
            return Err(FileError::IsDirectory);
        }
        std::fs::read(&path).map_err(|e| FileError::from_io(e, &path))
    }
}

impl World for DocWorld {
    fn library(&self) -> &LazyHash<Library> {
        &LIBRARY
    }

    fn book(&self) -> &LazyHash<FontBook> {
        &BOOK
    }

    fn main(&self) -> FileId {
        self.main.id()
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.main.id() {
            return Ok(self.main.clone());
        }
        let bytes = self.read(id)?;
        let text = String::from_utf8(bytes).map_err(|_| FileError::InvalidUtf8)?;
        Ok(Source::new(id, text))
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        if id == self.main.id() {
            return Ok(Bytes::from_string(self.main.clone()));
        }
        self.read(id).map(Bytes::new)
    }

    fn font(&self, _: usize) -> Option<Font> {
        None
    }

    fn today(&self, _: Option<Duration>) -> Option<Datetime> {
        None
    }
}
