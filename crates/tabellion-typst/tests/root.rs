//! Typst source reads files under its root and nowhere else.

use std::path::Path;

use nebu_docx::content::{Block, Inline};
use tabellion_typst::{Error, Input, Limits, convert};

/// The text of the first paragraph.
fn first_text(input: &Input) -> Result<String, Error> {
    let done = convert(input)?;
    Ok(match done.content.blocks.first() {
        Some(Block::Paragraph { content, .. }) => content
            .iter()
            .map(|i| match i {
                Inline::Text { text, .. } => text.as_str(),
                _ => "",
            })
            .collect(),
        other => panic!("a paragraph: {other:?}"),
    })
}

/// A root and, beside it, a directory outside it with a secret.
struct Dirs {
    _tmp: tempfile::TempDir,
    root: std::path::PathBuf,
    outside: std::path::PathBuf,
}

fn dirs() -> Dirs {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let outside = tmp.path().join("outside");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), "outside text").unwrap();
    std::fs::write(root.join("inside.txt"), "inside text").unwrap();
    Dirs {
        _tmp: tmp,
        root,
        outside,
    }
}

/// Makes a symbolic link, or says the platform will not let us.
fn link(target: &Path, at: &Path, dir: bool) -> bool {
    #[cfg(unix)]
    {
        let _ = dir;
        std::os::unix::fs::symlink(target, at).unwrap();
        true
    }
    #[cfg(windows)]
    {
        // Windows needs a privilege or developer mode for links.
        let made = if dir {
            std::os::windows::fs::symlink_dir(target, at)
        } else {
            std::os::windows::fs::symlink_file(target, at)
        };
        made.is_ok()
    }
}

fn refused(err: Error) -> String {
    let text = err.to_string();
    assert!(!text.contains("outside text"), "{text}");
    text
}

#[test]
fn a_link_to_a_file_outside_is_refused() {
    let d = dirs();
    if !link(
        &d.outside.join("secret.txt"),
        &d.root.join("leak.txt"),
        false,
    ) {
        return;
    }
    let err = first_text(&Input::text_in("#read(\"leak.txt\")", &d.root)).unwrap_err();
    let text = refused(err);
    assert!(text.contains("leak.txt leads outside"), "{text}");
}

#[test]
fn a_link_to_a_directory_outside_is_refused() {
    let d = dirs();
    if !link(&d.outside, &d.root.join("out"), true) {
        return;
    }
    let err = first_text(&Input::text_in("#read(\"out/secret.txt\")", &d.root)).unwrap_err();
    let text = refused(err);
    assert!(text.contains("out/secret.txt leads outside"), "{text}");
    // An import through it too, and an image.
    std::fs::write(d.outside.join("lib.typ"), "#let x = 1").unwrap();
    let err = convert(&Input::text_in("#import \"out/lib.typ\": x\n#x", &d.root)).unwrap_err();
    assert!(refused(err).contains("leads outside"));
    let err = convert(&Input::text_in("#image(\"out/secret.txt\")", &d.root)).unwrap_err();
    assert!(refused(err).contains("leads outside"));
}

#[test]
fn a_link_inside_the_root_is_followed() {
    let d = dirs();
    std::fs::create_dir(d.root.join("sub")).unwrap();
    // A relative link that stays inside, by way of `..`.
    if !link(
        Path::new("../inside.txt"),
        &d.root.join("sub/up.txt"),
        false,
    ) {
        return;
    }
    let got = first_text(&Input::text_in("#read(\"sub/up.txt\")", &d.root)).unwrap();
    assert_eq!(got, "inside text");
    link(Path::new("sub"), &d.root.join("again"), true);
    let got = first_text(&Input::text_in("#read(\"again/up.txt\")", &d.root)).unwrap();
    assert_eq!(got, "inside text");
    // A link with an absolute target is refused even when the target is
    // inside: the directory handle cannot tell where the root is.
    link(
        &d.root.join("inside.txt"),
        &d.root.join("sub/alias.txt"),
        false,
    );
    let err = first_text(&Input::text_in("#read(\"sub/alias.txt\")", &d.root)).unwrap_err();
    assert!(err.to_string().contains("leads outside"), "{err}");
}

#[test]
fn dot_dot_past_the_root_is_refused() {
    let d = dirs();
    let err = first_text(&Input::text_in("#read(\"../outside/secret.txt\")", &d.root)).unwrap_err();
    let text = refused(err);
    assert!(text.contains("escape the project root"), "{text}");
    // `..` that stays inside is a path like any other.
    std::fs::create_dir(d.root.join("sub")).unwrap();
    let got = first_text(&Input::text_in("#read(\"sub/../inside.txt\")", &d.root)).unwrap();
    assert_eq!(got, "inside text");
}

#[test]
fn an_absolute_path_starts_at_the_root() {
    let d = dirs();
    // Typst reads an absolute path from the root.
    let got = first_text(&Input::text_in("#read(\"/inside.txt\")", &d.root)).unwrap();
    assert_eq!(got, "inside text");
    // A path of the machine is a path under the root, which has none.
    let outside = d.outside.join("secret.txt");
    let source = format!("#read({:?})", outside.to_string_lossy().replace('\\', "/"));
    let err = first_text(&Input::text_in(source, &d.root)).unwrap_err();
    refused(err);
}

#[test]
fn source_given_as_text_reads_no_file() {
    let err = convert(&Input::text("#read(\"inside.txt\")")).unwrap_err();
    assert!(err.to_string().contains("reads no files"), "{err}");
}

#[test]
fn packages_are_refused_unless_a_directory_is_given() {
    let d = dirs();
    let source = "#import \"@preview/example:0.1.0\": hello\n#hello";
    let err = convert(&Input::text_in(source, &d.root)).unwrap_err();
    let text = err.to_string();
    assert!(text.contains("give a package directory"), "{text}");
    // The built-in package needs no directory.
    convert(&Input::text(
        "#import \"@local/tabellion:0.1.0\": table-style",
    ))
    .unwrap();
    // With a directory, the package is read from it, and only from it.
    let packages = d.root.join("packages");
    let pkg = packages.join("preview/example/0.1.0");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(
        pkg.join("typst.toml"),
        "[package]\nname = \"example\"\nversion = \"0.1.0\"\nentrypoint = \"lib.typ\"\n",
    )
    .unwrap();
    std::fs::write(pkg.join("lib.typ"), "#let hello = [Hello from a package]").unwrap();
    let input = Input::text_in(source, &d.root).with_packages(&packages);
    assert_eq!(first_text(&input).unwrap(), "Hello from a package");
    // A package's files are held to its own directory.
    if link(&d.outside.join("secret.txt"), &pkg.join("leak.txt"), false) {
        std::fs::write(pkg.join("lib.typ"), "#let hello = read(\"leak.txt\")").unwrap();
        let input = Input::text_in(source, &d.root).with_packages(&packages);
        refused(convert(&input).unwrap_err());
    }
    let missing = "#import \"@preview/absent:0.1.0\": x";
    let err = convert(&Input::text_in(missing, &d.root).with_packages(&packages)).unwrap_err();
    assert!(err.to_string().contains("absent"), "{err}");
}

#[test]
fn a_file_over_the_size_limit_is_named() {
    let d = dirs();
    std::fs::write(d.root.join("big.txt"), vec![b'a'; 2000]).unwrap();
    let limits = Limits {
        max_file_bytes: 1000,
        ..Limits::default()
    };
    let input = Input::text_in("#read(\"big.txt\")", &d.root).with_limits(limits);
    let text = convert(&input).unwrap_err().to_string();
    assert!(
        text.contains("big.txt is larger than 1000 bytes") && text.contains("max_file_bytes"),
        "{text}"
    );
}

#[test]
fn the_number_of_files_is_limited() {
    let d = dirs();
    for i in 0..5 {
        std::fs::write(d.root.join(format!("f{i}.txt")), "x").unwrap();
    }
    let limits = Limits {
        max_files: 3,
        ..Limits::default()
    };
    let source = "#for i in range(5) { read(\"f\" + str(i) + \".txt\") }";
    let input = Input::text_in(source, &d.root).with_limits(limits.clone());
    let text = convert(&input).unwrap_err().to_string();
    assert!(
        text.contains("f3.txt would be file 4") && text.contains("max_files"),
        "{text}"
    );
    // The same file read again counts once.
    let source = "#for i in range(5) { read(\"f0.txt\") }";
    convert(&Input::text_in(source, &d.root).with_limits(limits)).unwrap();
}

#[test]
fn the_mapping_stops_at_the_content_limits() {
    let mut limits = Limits::default();
    limits.content.max_items = 10_000;
    // A table over the limit: Typst resolves the grid, and the mapping
    // refuses it before it maps a cell. (A million cells takes Typst
    // itself seconds; the command line's --timeout test runs that.)
    let source = "#table(columns: 100, ..range(20000).map(str))";
    let err = convert(&Input::text(source).with_limits(limits.clone())).unwrap_err();
    assert!(matches!(err, Error::Limit { .. }), "{err}");
    assert!(err.to_string().contains("line 1, column 2"), "{err}");
    assert!(err.to_string().contains("max_items"), "{err}");
    // Paragraphs one by one stop at the limit too.
    let source = "#for i in range(20000) [Line #i\n\n]";
    let err = convert(&Input::text(source).with_limits(limits)).unwrap_err();
    assert!(err.to_string().contains("max_items"), "{err}");
    // Text bytes.
    let mut limits = Limits::default();
    limits.content.max_bytes = 1000;
    let err = convert(&Input::text("#(\"x\" * 2000)").with_limits(limits)).unwrap_err();
    assert!(err.to_string().contains("max_bytes"), "{err}");
    // Math text bytes.
    let mut limits = Limits::default();
    limits.content.max_bytes = 1;
    let err = convert(&Input::text("$ 123456789 $").with_limits(limits)).unwrap_err();
    assert!(matches!(err, Error::Limit { .. }), "{err}");
    assert!(err.to_string().contains("max_bytes"), "{err}");
    // Raw code text bytes.
    let mut limits = Limits::default();
    limits.content.max_bytes = 4;
    let err = convert(&Input::text("`123456789`").with_limits(limits)).unwrap_err();
    assert!(matches!(err, Error::Limit { .. }), "{err}");
    assert!(err.to_string().contains("max_bytes"), "{err}");
    // Generated quote marks and attribution prefix count against max_bytes.
    let mut limits = Limits::default();
    limits.content.max_bytes = 0;
    let err = convert(&Input::text("#quote[]").with_limits(limits.clone())).unwrap_err();
    assert!(matches!(err, Error::Limit { .. }), "{err}");
    assert!(err.to_string().contains("max_bytes"), "{err}");
    let err = convert(&Input::text("#quote(block: true, attribution: [])[]").with_limits(limits))
        .unwrap_err();
    assert!(matches!(err, Error::Limit { .. }), "{err}");
    assert!(err.to_string().contains("max_bytes"), "{err}");
    // Generated math delimiters count against max_bytes too.
    let mut limits = Limits::default();
    limits.content.max_bytes = 1;
    let err = convert(&Input::text("$ vec(x) $").with_limits(limits)).unwrap_err();
    assert!(matches!(err, Error::Limit { .. }), "{err}");
    assert!(err.to_string().contains("max_bytes"), "{err}");
    // Nesting depth: zero rejects even a plain paragraph.
    let mut limits = Limits::default();
    limits.content.max_depth = 0;
    let err = convert(&Input::text("Hello").with_limits(limits)).unwrap_err();
    assert!(matches!(err, Error::Limit { .. }), "{err}");
    assert!(err.to_string().contains("max_depth"), "{err}");
    // Nesting depth: deep list nesting stops at the limit.
    let mut limits = Limits::default();
    limits.content.max_depth = 3;
    let err =
        convert(&Input::text("- a\n  - b\n    - c\n      - d").with_limits(limits)).unwrap_err();
    assert!(matches!(err, Error::Limit { .. }), "{err}");
    assert!(err.to_string().contains("max_depth"), "{err}");
    // Nesting depth: nested math stops at the limit.
    let mut limits = Limits::default();
    limits.content.max_depth = 3;
    let err = convert(&Input::text("$ 1 / (1 / (1 / x)) $").with_limits(limits)).unwrap_err();
    assert!(matches!(err, Error::Limit { .. }), "{err}");
    assert!(err.to_string().contains("max_depth"), "{err}");
}

#[test]
fn deep_recursion_is_a_typst_error() {
    let source = "#let f(n) = if n == 0 { 0 } else { f(n - 1) + 1 }\n#f(100000)";
    let err = convert(&Input::text(source)).unwrap_err();
    assert!(matches!(err, Error::Typst { .. }), "{err}");
    assert!(
        err.to_string().contains("maximum function call depth"),
        "{err}"
    );
    let source = "#let n = 0\n#while n >= 0 { n += 1 }";
    let err = convert(&Input::text(source)).unwrap_err();
    assert!(err.to_string().contains("loop"), "{err}");
}
