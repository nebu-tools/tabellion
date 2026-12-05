//! The Typst world the mapping evaluates in: one main source, files
//! under a root directory, the `tabellion` package built in, and other
//! packages from a directory only when the caller names one. Nothing is
//! fetched from the network.
//!
//! There are no fonts. Evaluation and realisation need none; only
//! layout does, and the mapping never lays content out.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use cap_std::ambient_authority;
use cap_std::fs::Dir;

use typst_library::diag::{FileError, FileResult, PackageError};
use typst_library::foundations::{Bytes, Content, Datetime, Duration};
use typst_library::layout::Frame;
use typst_library::routines::Routines;
use typst_library::text::{Font, FontBook};
use typst_library::{Library, LibraryBuilder, World};
use typst_syntax::package::{PackageSpec, PackageVersion};
use typst_syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst_utils::LazyHash;

use crate::Limits;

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

static LIBRARY: LazyLock<LazyHash<Library>> = LazyLock::new(|| {
    use typst_library::foundations::NativeElement;

    let mut lib = LibraryBuilder::from_routines(&ROUTINES).build();
    let keep_fn = typst_library::foundations::NativeFuncData {
        function: typst_library::foundations::NativeFuncPtr(&|_, _, args| {
            let id: ecow::EcoString = args.expect("block id")?;
            args.clone().finish()?;
            let mut dict = typst_library::foundations::Dict::new();
            dict.insert(
                "tabellion-keep".into(),
                typst_library::foundations::Value::Str(id.into()),
            );
            let elem = typst_library::introspection::MetadataElem::new(
                typst_library::foundations::Value::Dict(dict),
            )
            .pack()
            .labelled(
                typst_library::foundations::Label::new(typst_utils::PicoStr::intern(
                    "tabellion-keep",
                ))
                .expect("valid keep marker label"),
            );
            Ok(typst_library::foundations::Value::Content(elem))
        }),
        name: "keep",
        title: "Keep",
        docs: "Keep a block from the source Word document byte-for-byte by its stable block id.",
        def_site: None,
        keywords: &[],
        contextual: false,
        scope: LazyLock::new(&typst_library::foundations::Scope::new),
        params: LazyLock::new(&Vec::new),
        returns: LazyLock::new(&|| typst_library::foundations::CastInfo::Any),
    };
    let leaked: &'static typst_library::foundations::NativeFuncData = Box::leak(Box::new(keep_fn));
    lib.global
        .scope_mut()
        .define("keep", typst_library::foundations::Func::from(leaked));

    let styled_fn = typst_library::foundations::NativeFuncData {
        function: typst_library::foundations::NativeFuncPtr(&|_, _, args| {
            let style: ecow::EcoString = args.expect("style name")?;
            let kind: Option<ecow::EcoString> = args.named("kind")?;
            let body: typst_library::foundations::Content = args.expect("body")?;
            args.clone().finish()?;
            let mut dict = typst_library::foundations::Dict::new();
            dict.insert(
                "tabellion-style".into(),
                typst_library::foundations::Value::Str(style.into()),
            );
            if let Some(k) = kind {
                dict.insert(
                    "kind".into(),
                    typst_library::foundations::Value::Str(k.into()),
                );
            }
            let marker = typst_library::introspection::MetadataElem::new(
                typst_library::foundations::Value::Dict(dict),
            )
            .pack()
            .labelled(
                typst_library::foundations::Label::new(typst_utils::PicoStr::intern(
                    "tabellion-style",
                ))
                .expect("valid style marker label"),
            );
            let end_marker = typst_library::introspection::MetadataElem::new(
                typst_library::foundations::Value::None,
            )
            .pack()
            .labelled(
                typst_library::foundations::Label::new(typst_utils::PicoStr::intern(
                    "tabellion-style-end",
                ))
                .expect("valid style end marker label"),
            );
            Ok(typst_library::foundations::Value::Content(
                typst_library::foundations::Content::sequence([marker, body, end_marker]),
            ))
        }),
        name: "styled",
        title: "Styled",
        docs: "Attach a Word paragraph or table style name (and optional pack kind) to a block.",
        def_site: None,
        keywords: &[],
        contextual: false,
        scope: LazyLock::new(&typst_library::foundations::Scope::new),
        params: LazyLock::new(&Vec::new),
        returns: LazyLock::new(&|| typst_library::foundations::CastInfo::Any),
    };
    let leaked_styled: &'static typst_library::foundations::NativeFuncData =
        Box::leak(Box::new(styled_fn));
    lib.global.scope_mut().define(
        "styled",
        typst_library::foundations::Func::from(leaked_styled),
    );
    LazyHash::new(lib)
});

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
    root: Option<Files>,
    packages: Option<Files>,
    limits: Limits,
    /// Every file read so far, by id: Typst asks for a file more than
    /// once, and each is read and counted once.
    read: Mutex<HashMap<FileId, FileResult<Bytes>>>,
}

/// A directory that files are read from, and nothing outside it.
///
/// Every read goes through [`Files::read`]. It opens the file relative to
/// a handle on the directory with `cap-std`, whose opens cannot leave the
/// directory: an absolute path, a `..` past the top, or a symbolic link
/// anywhere on the way that leads out of it is refused by the operating
/// system's own path walk, not by a check made before the open.
struct Files {
    dir: Result<Dir, String>,
    shown: PathBuf,
}

impl Files {
    fn open(path: &Path) -> Files {
        Files {
            dir: Dir::open_ambient_dir(path, ambient_authority())
                .map_err(|e| format!("cannot open the directory {}: {e}", path.display())),
            shown: path.to_path_buf(),
        }
    }

    /// The file at `vpath` under the directory, at most `max` bytes.
    fn read(&self, vpath: &VirtualPath, max: u64) -> FileResult<Vec<u8>> {
        let dir = self
            .dir
            .as_ref()
            .map_err(|e| FileError::Other(Some(e.as_str().into())))?;
        let rel = vpath.realize(Path::new("")).map_err(FileError::Realize)?;
        let shown = self.shown.join(&rel);
        let name = vpath.get_without_slash();
        let outside = |e: &std::io::Error| {
            // cap-std reports a way out of the directory as PermissionDenied
            // with this text, on every platform.
            e.to_string().contains("outside of the filesystem")
        };
        let fail = |e: std::io::Error| -> FileError {
            if outside(&e) {
                FileError::Other(Some(
                    format!(
                        "{name} leads outside {}; files are read only under it, \
                         and a symbolic link out of it is not followed",
                        self.shown.display()
                    )
                    .into(),
                ))
            } else {
                FileError::from_io(e, &shown)
            }
        };
        if rel.as_os_str().is_empty() {
            return Err(FileError::IsDirectory);
        }
        let file = dir.open(&rel).map_err(fail)?;
        let meta = file.metadata().map_err(fail)?;
        if meta.is_dir() {
            return Err(FileError::IsDirectory);
        }
        let too_big = || {
            FileError::Other(Some(
                format!("{name} is larger than {max} bytes, the limit for one file (Limits::max_file_bytes)").into(),
            ))
        };
        if meta.len() > max {
            return Err(too_big());
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        file.take(max.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(fail)?;
        if bytes.len() as u64 > max {
            return Err(too_big());
        }
        Ok(bytes)
    }
}

impl DocWorld {
    /// A world whose main file holds `text`. `name` is the main file's
    /// path under the root, for messages and relative paths.
    pub(crate) fn new(
        text: String,
        name: Option<&str>,
        root: Option<&Path>,
        packages: Option<&Path>,
        limits: Limits,
    ) -> DocWorld {
        let vpath = name
            .and_then(|n| VirtualPath::new(n).ok())
            .unwrap_or_else(|| {
                VirtualPath::new("main.typ").expect("a plain file name is a virtual path")
            });
        let id = RootedPath::new(VirtualRoot::Project, vpath).intern();
        DocWorld {
            main: Source::new(id, text),
            name: name.map(str::to_string),
            root: root.map(Files::open),
            packages: packages.map(Files::open),
            limits,
            read: Mutex::new(HashMap::new()),
        }
    }

    /// The main file's name, or `None` for source given as text.
    pub(crate) fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub(crate) fn main_source(&self) -> &Source {
        &self.main
    }

    pub(crate) fn limits(&self) -> &Limits {
        &self.limits
    }

    /// The one way a file is read: the built-in package from memory,
    /// another package from the package directory if the caller gave one,
    /// and a file of the project from under the root. Each file counts
    /// once against [`Limits::max_files`].
    fn read(&self, id: FileId) -> FileResult<Bytes> {
        let mut read = self.read.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(done) = read.get(&id) {
            return done.clone();
        }
        if read.len() >= self.limits.max_files {
            return Err(FileError::Other(Some(
                format!(
                    "{} would be file {} that the source reads; the limit is {} (Limits::max_files)",
                    id.get().vpath().get_without_slash(),
                    read.len() + 1,
                    self.limits.max_files
                )
                .into(),
            )));
        }
        let rooted = id.get();
        let max = self.limits.max_file_bytes;
        let done = match rooted.root() {
            VirtualRoot::Package(spec) if *spec == package_spec() => {
                builtin_file(rooted.vpath()).map(|s| Bytes::from_string(s.to_string()))
            }
            VirtualRoot::Package(spec) => match &self.packages {
                None => Err(FileError::Package(PackageError::Other(Some(
                    format!(
                        "packages other than @local/tabellion are not read; \
                         give a package directory to read {spec} from it"
                    )
                    .into(),
                )))),
                Some(files) => {
                    let path = VirtualPath::new(format!(
                        "{}/{}/{}/{}",
                        spec.namespace,
                        spec.name,
                        spec.version,
                        rooted.vpath().get_without_slash()
                    ))
                    .map_err(|_| FileError::Package(PackageError::NotFound(spec.clone())))?;
                    files.read(&path, max).map(Bytes::new).map_err(|e| match e {
                        FileError::NotFound(_)
                            if rooted.vpath().get_without_slash() == "typst.toml" =>
                        {
                            FileError::Package(PackageError::NotFound(spec.clone()))
                        }
                        e => e,
                    })
                }
            },
            VirtualRoot::Project => match &self.root {
                None => Err(FileError::Other(Some(
                    "this Typst source reads no files; give it as a file, or with a root \
                     directory, to read files next to it"
                        .into(),
                ))),
                Some(files) => files.read(rooted.vpath(), max).map(Bytes::new),
            },
        };
        read.insert(id, done.clone());
        done
    }
}

/// A file of the built-in package.
fn builtin_file(vpath: &VirtualPath) -> FileResult<&'static str> {
    match vpath.get_without_slash() {
        "lib.typ" => Ok(PACKAGE_SOURCE),
        "typst.toml" => Ok(PACKAGE_MANIFEST),
        other => Err(FileError::NotFound(Path::new(other).into())),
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
        let text = std::str::from_utf8(&bytes).map_err(|_| FileError::InvalidUtf8)?;
        Ok(Source::new(id, text.to_string()))
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        if id == self.main.id() {
            return Ok(Bytes::from_string(self.main.clone()));
        }
        self.read(id)
    }

    fn font(&self, _: usize) -> Option<Font> {
        None
    }

    fn today(&self, _: Option<Duration>) -> Option<Datetime> {
        None
    }
}
