//! CLI handlers for `tabellion fill` and `tabellion apply`.

use std::path::{Path, PathBuf};

use nebu_docx::ops::{self, ApplyFile, ApplyOptions, TypstEvaluator};
use nebu_docx::pack::{CheckFinding, Pack};
use nebu_docx::{Content, Document, Error, Locator, Place, ProtectionOptions, Track, WriteOptions};
use serde::Serialize;

use crate::bounded;

/// Bridges `nebu_docx::ops::TypstEvaluator` to `tabellion_typst`.
struct CliTypst {
    bounds: bounded::Bounds,
}

impl TypstEvaluator for CliTypst {
    fn eval_inline(&self, source: &str, base_dir: Option<&Path>) -> Result<Content, Error> {
        let input = match base_dir {
            Some(dir) => tabellion_typst::Input::text_in(source, dir),
            None => tabellion_typst::Input::text(source),
        };
        let done = tabellion_typst::convert(&input).map_err(|e| Error::Invalid(e.to_string()))?;
        for w in &done.warnings {
            eprintln!("warning: {w}");
        }
        Ok(done.content)
    }

    fn eval_file(&self, path: &Path) -> Result<Content, Error> {
        if self.bounds.any() {
            return bounded::content(path, self.bounds).map_err(Error::Invalid);
        }
        let input =
            tabellion_typst::Input::file(path).map_err(|e| Error::Invalid(e.to_string()))?;
        let done = tabellion_typst::convert(&input).map_err(|e| Error::Invalid(e.to_string()))?;
        for w in &done.warnings {
            eprintln!("warning: {w}");
        }
        Ok(done.content)
    }
}

/// Source content paired with a `--at SLOT` argument in `tabellion fill`.
#[derive(Debug, Clone)]
pub(crate) enum SlotSource {
    Typst(PathBuf),
    Content(PathBuf),
}

pub(crate) struct FillArgs<'a> {
    pub input: &'a Path,
    pub output: &'a Path,
    pub pack: Option<&'a Path>,
    pub set: &'a [String],
    pub slots: Vec<(String, SlotSource)>,
    pub author: Option<&'a str>,
    pub track: bool,
    pub allow_protected: bool,
    pub strict: bool,
    pub json: bool,
    pub bounds: bounded::Bounds,
}

#[derive(Serialize)]
struct FillJsonReport {
    output: String,
    fields_replaced: usize,
    slots_filled: usize,
    blocks_inserted: usize,
    fields_updated: usize,
    findings: Vec<CheckFinding>,
}

pub(crate) fn fill(args: FillArgs<'_>) -> Result<bool, String> {
    // Parse --set KEY=VALUE pairs before touching anything.
    let mut pairs: Vec<(String, String)> = Vec::with_capacity(args.set.len());
    for raw in args.set {
        let Some((k, v)) = raw.split_once('=') else {
            return Err(format!("--set {raw:?} must be in KEY=VALUE form"));
        };
        if k.trim().is_empty() {
            return Err(format!("--set {raw:?} has an empty key"));
        }
        pairs.push((k.to_string(), v.to_string()));
    }

    let mut doc = Document::open(args.input).map_err(|e| match e {
        Error::Io { source, .. } => format!("cannot read {}: {source}", args.input.display()),
        e => format!("{}: {e}", args.input.display()),
    })?;

    let pack = match args.pack {
        Some(path) => {
            let p = Pack::from_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
            p.verify_template(&doc, Some(args.input))
                .map_err(|e| format!("{}: {e}", args.input.display()))?;
            p.check_required_kinds(&mut doc)
                .map_err(|e| format!("{}: {e}", args.input.display()))?;
            Some(p)
        }
        None => None,
    };

    // Determine tracking: --author enables tracking, or --track falls back to pack [tracking].author.
    let track = if let Some(author) = args.author {
        if author.trim().is_empty() {
            return Err("--author cannot be empty".into());
        }
        Some(Track::now(author))
    } else if args.track {
        let author = pack
            .as_ref()
            .and_then(|p| p.tracking.author.as_deref())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                "--track requires --author or a pack with [tracking].author".to_string()
            })?;
        Some(Track::now(author))
    } else {
        None
    };

    // 1. Fill --set KEY=VALUE fields.
    let fields_replaced = if pairs.is_empty() {
        0
    } else {
        ops::fill_fields(
            &mut doc,
            &pairs,
            pack.as_ref(),
            track.as_ref(),
            args.allow_protected,
        )
        .map_err(|e| format!("{}: {e}", args.input.display()))?
    };

    // 2. Fill --at SLOT content insertions.
    let typst = CliTypst {
        bounds: args.bounds,
    };
    let mut blocks_inserted = 0usize;
    let slots_filled = args.slots.len();
    for (slot, source) in &args.slots {
        let (content, files_dir) = match source {
            SlotSource::Typst(path) => {
                let c = typst
                    .eval_file(path)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                let dir = path
                    .parent()
                    .map(|p| {
                        if p.as_os_str().is_empty() {
                            Path::new(".")
                        } else {
                            p
                        }
                    })
                    .map(Path::to_path_buf);
                (c, dir)
            }
            SlotSource::Content(path) => {
                let bytes = std::fs::read(path)
                    .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
                let c =
                    Content::from_json(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
                let dir = path
                    .parent()
                    .map(|p| {
                        if p.as_os_str().is_empty() {
                            Path::new(".")
                        } else {
                            p
                        }
                    })
                    .map(Path::to_path_buf);
                (c, dir)
            }
        };
        let loc = Locator::placeholder(slot).map_err(|e| e.to_string())?;
        let node = {
            let views = doc
                .views()
                .map_err(|e| format!("{}: {e}", args.input.display()))?;
            let block = match &pack {
                Some(p) => p.locate(views, &loc),
                None => views.locate(&loc),
            }
            .map_err(|e| format!("{}: {e}", args.input.display()))?;
            if !args.allow_protected
                && let Some(p) = &pack
                && let Some(kind_name) = p
                    .protected_kind_for(block, views.styles())
                    .map_err(|e| format!("{}: {e}", args.input.display()))?
            {
                return Err(format!(
                    "{}: {}",
                    args.input.display(),
                    Error::Protected {
                        tag: format!("kind:{kind_name}")
                    }
                ));
            }
            block.node
        };
        let mut opts = WriteOptions::for_content(&content, files_dir);
        opts.track = track.clone();
        opts.allow_protected = args.allow_protected;
        if let Some(p) = &pack {
            let styles = doc
                .views()
                .map_err(|e| format!("{}: {e}", args.input.display()))?
                .styles()
                .clone();
            opts.roles = p
                .resolve_roles(&styles)
                .map_err(|e| format!("{}: {e}", args.input.display()))?;
            opts.captions = p.captions();
            opts.protected_prefixes = p.protect.prefixes.clone();
        }
        doc.insert(Place::Replace(node), &content.blocks, &opts)
            .map_err(|e| format!("{}: {e}", args.input.display()))?;
        blocks_inserted += content.blocks.len();
    }

    // 3. Recompute non-layout fields.
    let field_opts = ProtectionOptions {
        allow_protected: args.allow_protected,
        protected_prefixes: pack
            .as_ref()
            .map(|p| p.protect.prefixes.clone())
            .unwrap_or_default(),
    };
    let fields_updated = doc
        .update_fields_with_options(&field_opts)
        .map_err(|e| format!("{}: {e}", args.input.display()))?;

    // 4. Run pack [checks].
    let findings = match &pack {
        Some(p) => p
            .run_checks(&mut doc)
            .map_err(|e| format!("{}: {e}", args.input.display()))?,
        None => Vec::new(),
    };

    if args.strict && !findings.is_empty() {
        let preview: Vec<String> = findings
            .iter()
            .take(5)
            .map(|f| format!("{} at {}: {:?}", f.kind, f.location, f.matched))
            .collect();
        return Err(format!(
            "{}: {} check {} found: {}",
            args.input.display(),
            findings.len(),
            if findings.len() == 1 {
                "finding"
            } else {
                "findings"
            },
            preview.join("; ")
        ));
    }

    doc.save(args.output).map_err(|e| e.to_string())?;

    if args.json {
        let report = FillJsonReport {
            output: args.output.display().to_string(),
            fields_replaced,
            slots_filled,
            blocks_inserted,
            fields_updated,
            findings,
        };
        let out = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
        println!("{out}");
    } else {
        println!(
            "{}: filled {} {}, {} {} ({} {}), updated {} {}",
            args.output.display(),
            fields_replaced,
            if fields_replaced == 1 {
                "field"
            } else {
                "fields"
            },
            slots_filled,
            if slots_filled == 1 { "slot" } else { "slots" },
            blocks_inserted,
            if blocks_inserted == 1 {
                "block"
            } else {
                "blocks"
            },
            fields_updated,
            if fields_updated == 1 {
                "field"
            } else {
                "fields"
            },
        );
        for f in &findings {
            eprintln!("check ({}): {} at {:?}", f.kind, f.matched, f.location);
        }
    }
    Ok(true)
}

pub(crate) fn apply_cmd(
    input: &Path,
    ops_path: &Path,
    output: &Path,
    pack_path: Option<&Path>,
    json: bool,
) -> Result<bool, String> {
    let mut doc = Document::open(input).map_err(|e| match e {
        Error::Io { source, .. } => format!("cannot read {}: {source}", input.display()),
        e => format!("{}: {e}", input.display()),
    })?;
    let raw = std::fs::read_to_string(ops_path)
        .map_err(|e| format!("cannot read {}: {e}", ops_path.display()))?;
    let spec: ApplyFile =
        serde_json::from_str(&raw).map_err(|e| format!("{}: {e}", ops_path.display()))?;
    let pack = match pack_path {
        Some(p) => Some(Pack::from_file(p).map_err(|e| format!("{}: {e}", p.display()))?),
        None => None,
    };
    let base_dir = ops_path.parent().map(|p| {
        if p.as_os_str().is_empty() {
            Path::new(".")
        } else {
            p
        }
    });
    let typst = CliTypst {
        bounds: bounded::Bounds {
            timeout: None,
            max_memory_mb: None,
        },
    };
    let opts = ApplyOptions {
        base_dir,
        pack: pack.as_ref(),
        typst: &typst,
    };
    let report =
        ops::apply(&mut doc, &spec, &opts).map_err(|e| format!("{}: {e}", input.display()))?;
    doc.save(output).map_err(|e| e.to_string())?;

    if json {
        let out = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
        println!("{out}");
    } else {
        let total = report.operations.len();
        let skipped: usize = report.operations.iter().map(|o| o.skipped.len()).sum();
        let mut line = format!(
            "{}: applied {total} {}",
            output.display(),
            if total == 1 {
                "operation"
            } else {
                "operations"
            }
        );
        if skipped > 0 {
            line.push_str(&format!(
                " ({skipped} {} skipped)",
                if skipped == 1 { "cell" } else { "cells" }
            ));
        }
        println!("{line}");
        for op in &report.operations {
            for cell in &op.skipped {
                eprintln!(
                    "skipped cell ({}, {}) in op {} ({}): {}",
                    cell.row, cell.col, op.index, op.op, cell.reason
                );
            }
        }
    }
    Ok(true)
}
