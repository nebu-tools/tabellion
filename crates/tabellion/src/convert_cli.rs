//! CLI handler for `tabellion convert`.

use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;

use cap_std::ambient_authority;
use cap_std::fs::Dir;
use clap::ValueEnum;
use nebu_docx::content::{Block, Content, ContentLimits, Image, Inline, Source};
use nebu_docx::convert::{self, ExtractOptions, ImageExtract};
use nebu_docx::pack::Pack;
use nebu_docx::{Document, Error, Revisions, Track, WriteOptions};
use serde::Serialize;

use crate::bounded;

/// Supported conversion formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ConvertFormat {
    Docx,
    Typst,
    Markdown,
    Json,
}

impl ConvertFormat {
    fn from_path(path: &Path) -> Option<ConvertFormat> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "docx" => Some(ConvertFormat::Docx),
            "typ" | "typst" => Some(ConvertFormat::Typst),
            "md" | "markdown" => Some(ConvertFormat::Markdown),
            "json" => Some(ConvertFormat::Json),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            ConvertFormat::Docx => "docx",
            ConvertFormat::Typst => "typst",
            ConvertFormat::Markdown => "markdown",
            ConvertFormat::Json => "json",
        }
    }
}

pub(crate) struct ConvertArgs<'a> {
    pub input: &'a Path,
    pub output: &'a Path,
    pub template: Option<&'a Path>,
    pub source: Option<&'a Path>,
    pub pack: Option<&'a Path>,
    pub revisions: Revisions,
    pub author: Option<&'a str>,
    pub from: Option<ConvertFormat>,
    pub to: Option<ConvertFormat>,
    pub bounds: bounded::Bounds,
    pub json: bool,
}

#[derive(Serialize)]
struct ConvertReport {
    input: String,
    output: String,
    from: ConvertFormat,
    to: ConvertFormat,
    blocks: usize,
    kept_blocks: usize,
}

/// Exit status 2 for CLI usage errors (e.g. missing `--template` or unknown format).
const USAGE: u8 = 2;

pub(crate) fn run(args: ConvertArgs<'_>) -> Result<bool, String> {
    let from = match args.from.or_else(|| ConvertFormat::from_path(args.input)) {
        Some(f) => f,
        None => {
            bounded::EXIT.store(USAGE, Ordering::Relaxed);
            return Err(format!(
                "cannot infer input format from {}; pass --from docx|typst|markdown|json",
                args.input.display()
            ));
        }
    };
    let to = match args.to.or_else(|| ConvertFormat::from_path(args.output)) {
        Some(f) => f,
        None => {
            bounded::EXIT.store(USAGE, Ordering::Relaxed);
            return Err(format!(
                "cannot infer output format from {}; pass --to docx|typst|markdown|json",
                args.output.display()
            ));
        }
    };

    if from == ConvertFormat::Docx && to == ConvertFormat::Docx {
        bounded::EXIT.store(USAGE, Ordering::Relaxed);
        return Err(
            "converting .docx to .docx is not supported; use `roundtrip` or `compare`".into(),
        );
    }
    if to == ConvertFormat::Docx && args.template.is_none() {
        bounded::EXIT.store(USAGE, Ordering::Relaxed);
        return Err("converting to .docx requires --template FILE".into());
    }
    if let Some(author) = args.author
        && author.trim().is_empty()
    {
        bounded::EXIT.store(USAGE, Ordering::Relaxed);
        return Err("--author cannot be empty".into());
    }

    let pack = match args.pack {
        Some(p) => Some(Pack::from_file(p).map_err(|e| format!("{}: {e}", p.display()))?),
        None => None,
    };

    // 1. Read input into Content.
    let (mut content, files_dir) = match from {
        ConvertFormat::Docx => {
            let mut doc = Document::open(args.input).map_err(|e| open_err(args.input, e))?;
            let img_extract = image_extract_for_output(args.output);
            let opts = ExtractOptions {
                revisions: args.revisions,
                pack: pack.clone(),
                extract_images: Some(img_extract),
            };
            let c = convert::extract_content(&mut doc, &opts)
                .map_err(|e| format!("{}: {e}", args.input.display()))?;
            (c, None)
        }
        ConvertFormat::Json => {
            let bytes = std::fs::read(args.input)
                .map_err(|e| format!("cannot read {}: {e}", args.input.display()))?;
            let c =
                Content::from_json(&bytes).map_err(|e| format!("{}: {e}", args.input.display()))?;
            let dir = parent_dir(args.input);
            (c, Some(dir))
        }
        ConvertFormat::Typst => {
            let c = if args.bounds.any() {
                bounded::content(args.input, args.bounds)?
            } else {
                let input = tabellion_typst::Input::file(args.input).map_err(|e| e.to_string())?;
                let done = tabellion_typst::convert(&input).map_err(|e| e.to_string())?;
                for w in &done.warnings {
                    eprintln!("warning: {w}");
                }
                done.content
            };
            let dir = parent_dir(args.input);
            (c, Some(dir))
        }
        ConvertFormat::Markdown => {
            let limits = ContentLimits::default();
            let bytes = read_bounded_file(args.input, limits.max_bytes)?;
            let text = String::from_utf8(bytes)
                .map_err(|_| format!("{}: file is not valid UTF-8", args.input.display()))?;
            let mut c = convert::from_markdown(&text, &limits)
                .map_err(|e| format!("{}: {e}", args.input.display()))?;
            let md_dir = parent_dir(args.input);
            if to == ConvertFormat::Docx {
                // Confine Markdown relative image reads strictly inside the
                // Markdown file's directory using `cap-std`.
                resolve_markdown_images_confined(&mut c, &md_dir, limits.max_bytes)?;
            }
            (c, None)
        }
    };

    let block_count = content.blocks.len();
    let kept_count = content
        .blocks
        .iter()
        .filter(|b| matches!(b, Block::Keep { .. }))
        .count();

    // 2. Write output from Content.
    match to {
        ConvertFormat::Json => {
            let text = content.to_json();
            write_text_output(args.output, &text)?;
        }
        ConvertFormat::Typst => {
            let text = convert::to_typst(&content, pack.as_ref());
            write_text_output(args.output, &text)?;
        }
        ConvertFormat::Markdown => {
            let text = convert::to_markdown(&content);
            write_text_output(args.output, &text)?;
        }
        ConvertFormat::Docx => {
            let tpl_path = args.template.expect("checked above");
            let mut template = Document::open(tpl_path).map_err(|e| open_err(tpl_path, e))?;
            if let Some(p) = &pack {
                p.verify_template(&template, Some(tpl_path))
                    .map_err(|e| format!("{}: {e}", tpl_path.display()))?;
            }
            let mut source_doc = match args.source {
                Some(sp) => Some(Document::open(sp).map_err(|e| open_err(sp, e))?),
                None => None,
            };

            let mut opts = WriteOptions::for_content(&content, files_dir);
            if let Some(p) = &pack {
                let styles = template
                    .views()
                    .map_err(|e| format!("{}: {e}", tpl_path.display()))?
                    .styles();
                opts.roles = p
                    .resolve_roles(styles)
                    .map_err(|e| format!("{}: {e}", tpl_path.display()))?;
                opts.captions = p.captions();
                opts.protected_prefixes = p.protect.prefixes.clone();
            }
            if let Some(author) = args.author {
                opts.track = Some(Track::now(author));
            }

            convert::write_to_document(&mut template, source_doc.as_mut(), &content, &opts)
                .map_err(|e| format!("{}: {e}", args.output.display()))?;
            // Re-clear content in case anything moved; save template.
            let _ = &mut content;
            template
                .save(args.output)
                .map_err(|e| format!("cannot write {}: {e}", args.output.display()))?;
        }
    }

    if args.json {
        let report = ConvertReport {
            input: args.input.display().to_string(),
            output: args.output.display().to_string(),
            from,
            to,
            blocks: block_count,
            kept_blocks: kept_count,
        };
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
    } else {
        println!(
            "Converted {} ({}) -> {} ({}): {} block{}{}",
            args.input.display(),
            from.label(),
            args.output.display(),
            to.label(),
            block_count,
            if block_count == 1 { "" } else { "s" },
            if kept_count > 0 {
                format!(", {kept_count} kept")
            } else {
                String::new()
            }
        );
    }

    Ok(true)
}

fn image_extract_for_output(output: &Path) -> ImageExtract {
    let parent = parent_dir(output);
    let stem = output
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("document");
    let media_dir_name = format!("{stem}_media");
    ImageExtract {
        dir: parent.join(&media_dir_name),
        rel_prefix: media_dir_name,
    }
}

fn parent_dir(path: &Path) -> PathBuf {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

fn open_err(path: &Path, e: Error) -> String {
    match e {
        Error::Io { source, .. } => format!("cannot read {}: {source}", path.display()),
        other => format!("{}: {other}", path.display()),
    }
}

fn write_text_output(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create directory {}: {e}", parent.display()))?;
    }
    std::fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn read_bounded_file(path: &Path, max_bytes: usize) -> Result<Vec<u8>, String> {
    let file =
        std::fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut buf = Vec::new();
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if buf.len() > max_bytes {
        return Err(format!(
            "{}: file is larger than {max_bytes} bytes (ContentLimits::max_bytes)",
            path.display()
        ));
    }
    Ok(buf)
}

/// Resolves every `Source::File` in `content` by opening it strictly under
/// `base_dir` via `cap-std` (refusing absolute paths, `..`, backslashes, and
/// symlinks escaping `base_dir`), replacing it with `Source::Data(bytes)`.
fn resolve_markdown_images_confined(
    content: &mut Content,
    base_dir: &Path,
    max_file_bytes: usize,
) -> Result<(), String> {
    let mut dir: Option<Dir> = None;
    for blk in &mut content.blocks {
        resolve_block_images(blk, base_dir, &mut dir, max_file_bytes)?;
    }
    Ok(())
}

fn resolve_block_images(
    block: &mut Block,
    base_dir: &Path,
    dir: &mut Option<Dir>,
    max_file_bytes: usize,
) -> Result<(), String> {
    match block {
        Block::Paragraph { content, .. } | Block::Heading { content, .. } => {
            for inl in content {
                resolve_inline_images(inl, base_dir, dir, max_file_bytes)?;
            }
        }
        Block::List(list) => {
            for item in &mut list.items {
                for inl in &mut item.content {
                    resolve_inline_images(inl, base_dir, dir, max_file_bytes)?;
                }
                if let Some(sub) = &mut item.list {
                    let mut sub_blk = Block::List(*sub.clone());
                    resolve_block_images(&mut sub_blk, base_dir, dir, max_file_bytes)?;
                    if let Block::List(updated) = sub_blk {
                        **sub = updated;
                    }
                }
                for sub in &mut item.extra_lists {
                    let mut sub_blk = Block::List(sub.clone());
                    resolve_block_images(&mut sub_blk, base_dir, dir, max_file_bytes)?;
                    if let Block::List(updated) = sub_blk {
                        *sub = updated;
                    }
                }
            }
        }
        Block::Table(table) => {
            if let Some(cap) = &mut table.caption {
                for inl in cap {
                    resolve_inline_images(inl, base_dir, dir, max_file_bytes)?;
                }
            }
            for row in &mut table.rows {
                for cell in &mut row.cells {
                    for b in &mut cell.content {
                        resolve_block_images(b, base_dir, dir, max_file_bytes)?;
                    }
                }
            }
        }
        Block::Figure { image, caption, .. } => {
            resolve_image(image, base_dir, dir, max_file_bytes)?;
            for inl in caption {
                resolve_inline_images(inl, base_dir, dir, max_file_bytes)?;
            }
        }
        Block::Image { image } => {
            resolve_image(image, base_dir, dir, max_file_bytes)?;
        }
        Block::Equation { .. } | Block::PageBreak | Block::Raw { .. } | Block::Keep { .. } => {}
    }
    Ok(())
}

fn resolve_inline_images(
    inline: &mut Inline,
    base_dir: &Path,
    dir: &mut Option<Dir>,
    max_file_bytes: usize,
) -> Result<(), String> {
    match inline {
        Inline::Image { image } => resolve_image(image, base_dir, dir, max_file_bytes),
        Inline::Link { content, .. } => {
            for inl in content {
                resolve_inline_images(inl, base_dir, dir, max_file_bytes)?;
            }
            Ok(())
        }
        Inline::Footnote { content } => {
            for blk in content {
                resolve_block_images(blk, base_dir, dir, max_file_bytes)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn resolve_image(
    image: &mut Image,
    base_dir: &Path,
    dir: &mut Option<Dir>,
    max_file_bytes: usize,
) -> Result<(), String> {
    let Source::File(ref rel_str) = image.source else {
        return Ok(());
    };
    let normalized = rel_str.replace('\\', "/");
    let rel = Path::new(&normalized);
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                Component::Prefix(_) | Component::RootDir | Component::ParentDir
            )
        })
    {
        return Err(format!(
            "image path {rel_str:?} leads outside {}; give a relative path without '..'",
            base_dir.display()
        ));
    }

    let handle = match dir {
        Some(d) => d,
        None => {
            let opened = Dir::open_ambient_dir(base_dir, ambient_authority())
                .map_err(|e| format!("cannot open directory {}: {e}", base_dir.display()))?;
            dir.insert(opened)
        }
    };

    let file = handle.open(rel).map_err(|e| {
        if e.to_string().contains("outside of the filesystem") {
            format!(
                "image path {rel_str:?} leads outside {}; symbolic links outside the directory are not followed",
                base_dir.display()
            )
        } else {
            format!("cannot read image {rel_str:?} in {}: {e}", base_dir.display())
        }
    })?;

    let mut bytes = Vec::new();
    file.take(max_file_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read image {rel_str:?}: {e}"))?;
    if bytes.len() > max_file_bytes {
        return Err(format!(
            "image {rel_str:?} is larger than {max_file_bytes} bytes"
        ));
    }
    image.source = Source::Data(bytes);
    Ok(())
}
