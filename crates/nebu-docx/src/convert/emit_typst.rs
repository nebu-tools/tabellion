//! Emits Tabellion's `Content` model as clean, valid Typst source.

use std::fmt::Write as _;

use crate::content::{
    Align, Block, Cell, Content, Image, Inline, LinkTarget, List, Marks, Source, Table,
};
use crate::pack::{Pack, StyleRef};
use crate::xml::{NodeId, NodeKind, Tree};

const M: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";

/// Renders `content` as clean, readable Typst source in the pack's vocabulary.
pub fn to_typst(content: &Content, pack: Option<&Pack>) -> String {
    let mut out = String::new();
    for (idx, block) in content.blocks.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        emit_block(block, pack, &mut out);
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

fn style_ref_matches(sr: &StyleRef, style_name: &str) -> bool {
    match sr {
        StyleRef::Name(target) => target.eq_ignore_ascii_case(style_name),
        StyleRef::Pattern { pattern } => {
            regex::Regex::new(pattern).is_ok_and(|re| re.is_match(style_name))
        }
    }
}

fn pack_kind_for_style<'a>(pack: Option<&'a Pack>, style_name: &str) -> Option<&'a str> {
    let pack = pack?;
    pack.kinds.iter().find_map(|k| {
        k.style
            .as_ref()
            .filter(|sr| style_ref_matches(sr, style_name))
            .map(|_| k.name.as_str())
    })
}

fn is_pack_default_table_style(pack: Option<&Pack>, style_name: &str) -> bool {
    pack.and_then(|p| p.styles.default_table_style.as_ref())
        .is_some_and(|sr| style_ref_matches(sr, style_name))
}

fn emit_block(block: &Block, pack: Option<&Pack>, out: &mut String) {
    match block {
        Block::Heading {
            level,
            content,
            label,
        } => {
            for _ in 0..(*level).clamp(1, 9) {
                out.push('=');
            }
            out.push(' ');
            emit_inlines(content, pack, out);
            if let Some(lbl) = label {
                let _ = write!(out, " <{lbl}>");
            }
            out.push('\n');
        }
        Block::Paragraph {
            style,
            align,
            content,
        } => {
            let mut body = String::new();
            emit_paragraph_inlines(content, pack, &mut body);

            let aligned_body = if let Some(a) = align
                && !matches!(a, Align::Left | Align::Justify)
            {
                format!("#align({})[{body}]", typst_align(*a))
            } else {
                body
            };

            if let Some(style_name) = style.as_deref() {
                if let Some(kind_name) = pack_kind_for_style(pack, style_name) {
                    let _ = writeln!(
                        out,
                        "#styled(\"{}\", kind: \"{}\")[{aligned_body}]",
                        escape_typst_string(style_name),
                        escape_typst_string(kind_name),
                    );
                    return;
                }
                let is_quote = style_name.eq_ignore_ascii_case("quote")
                    || style_name.eq_ignore_ascii_case("block text");
                if is_quote {
                    let _ = writeln!(out, "#quote(block: true)[{aligned_body}]");
                    return;
                }
                let _ = writeln!(
                    out,
                    "#styled(\"{}\")[{aligned_body}]",
                    escape_typst_string(style_name),
                );
                return;
            }

            out.push_str(&aligned_body);
            out.push('\n');
        }
        Block::List(list) => {
            emit_list(list, 0, pack, out);
        }
        Block::Table(table) => {
            emit_table(table, pack, out);
        }
        Block::Figure {
            image,
            caption,
            label,
        } => {
            out.push_str("#figure(\n  ");
            emit_image_expr(image, out);
            out.push_str(",\n  caption: [");
            emit_inlines(caption, pack, out);
            out.push_str("],\n)");
            if let Some(lbl) = label {
                let _ = write!(out, " <{lbl}>");
            }
            out.push('\n');
        }
        Block::Image { image } => {
            out.push('#');
            emit_image_expr(image, out);
            out.push('\n');
        }
        Block::Equation { math, label } => {
            let expr = omml_to_typst(&math.omml);
            let _ = write!(out, "$ {expr} $");
            if let Some(lbl) = label {
                let _ = write!(out, " <{lbl}>");
            }
            out.push('\n');
        }
        Block::PageBreak => {
            out.push_str("#pagebreak()\n");
        }
        Block::Keep { id } => {
            let _ = writeln!(out, "#keep(\"{}\")", escape_typst_string(id));
        }
        Block::Raw { .. } => {
            out.push_str("// raw OOXML block omitted\n");
        }
    }
}

fn emit_list(list: &List, indent: usize, pack: Option<&Pack>, out: &mut String) {
    let marker = if list.ordered { "+ " } else { "- " };
    for item in &list.items {
        for _ in 0..indent {
            out.push_str("  ");
        }
        out.push_str(marker);
        emit_inlines(&item.content, pack, out);
        out.push('\n');
        if let Some(sub) = &item.list {
            emit_list(sub, indent + 1, pack, out);
        }
    }
}

fn emit_table(table: &Table, pack: Option<&Pack>, out: &mut String) {
    let custom_style = table
        .style
        .as_deref()
        .filter(|s| !is_pack_default_table_style(pack, s));

    if let Some(style_name) = custom_style {
        let _ = writeln!(out, "#styled(\"{}\")[", escape_typst_string(style_name));
    }

    let cols = table_column_count(table).max(1);
    let has_figure = table.caption.is_some() || table.label.is_some();
    if has_figure {
        out.push_str("#figure(\n");
    }

    let indent = if has_figure { "  " } else { "" };
    if has_figure {
        let _ = writeln!(out, "{indent}table(");
    } else {
        let _ = writeln!(out, "{indent}#table(");
    }
    let _ = writeln!(out, "{indent}  columns: {cols},");

    if table.header_rows > 0 {
        let _ = writeln!(out, "{indent}  table.header(");
        for row in table.rows.iter().take(table.header_rows) {
            for cell in &row.cells {
                let _ = write!(out, "{indent}    ");
                emit_cell(cell, pack, out);
                out.push_str(",\n");
            }
        }
        let _ = writeln!(out, "{indent}  ),");
    }

    for row in table.rows.iter().skip(table.header_rows) {
        for cell in &row.cells {
            let _ = write!(out, "{indent}  ");
            emit_cell(cell, pack, out);
            out.push_str(",\n");
        }
    }

    let _ = write!(out, "{indent})");
    if has_figure {
        out.push_str(",\n");
        if let Some(cap) = &table.caption {
            out.push_str("  caption: [");
            emit_inlines(cap, pack, out);
            out.push_str("],\n");
        }
        out.push(')');
        if let Some(lbl) = &table.label {
            let _ = write!(out, " <{lbl}>");
        }
    }
    out.push('\n');

    if custom_style.is_some() {
        out.push_str("]\n");
    }
}

fn emit_cell(cell: &Cell, pack: Option<&Pack>, out: &mut String) {
    let mut args: Vec<String> = Vec::new();
    if cell.column_span > 1 {
        args.push(format!("colspan: {}", cell.column_span));
    }
    if cell.row_span > 1 {
        args.push(format!("rowspan: {}", cell.row_span));
    }
    if let Some(a) = cell.align {
        args.push(format!("align: {}", typst_align(a)));
    }
    if let Some(c) = &cell.shading {
        args.push(format!("fill: rgb(\"#{}\")", c.hex()));
    }

    if !args.is_empty() {
        let _ = write!(out, "table.cell({})", args.join(", "));
    }
    out.push('[');
    for (idx, blk) in cell.content.iter().enumerate() {
        if idx > 0 {
            out.push_str("\n\n");
        }
        match blk {
            Block::Paragraph { content, .. } => emit_paragraph_inlines(content, pack, out),
            other => {
                let mut inner = String::new();
                emit_block(other, pack, &mut inner);
                out.push_str(inner.trim_end());
            }
        }
    }
    out.push(']');
}

fn table_column_count(table: &Table) -> usize {
    let Some(first) = table.rows.first() else {
        return 1;
    };
    first.cells.iter().map(|c| c.column_span.max(1)).sum()
}

fn typst_align(a: Align) -> &'static str {
    match a {
        Align::Left | Align::Justify => "left",
        Align::Center => "center",
        Align::Right | Align::Decimal => "right",
    }
}

fn emit_image_expr(image: &Image, out: &mut String) {
    let path = match &image.source {
        Source::File(p) => p.as_str(),
        Source::Data(_) => "image.png",
    };
    let _ = write!(out, "image(\"{}\"", escape_typst_string(path));
    if let Some(w) = image.width {
        let _ = write!(out, ", width: {:.1}pt", w);
    }
    if let Some(alt) = &image.alt {
        let _ = write!(out, ", alt: \"{}\"", escape_typst_string(alt));
    }
    out.push(')');
}

fn emit_paragraph_inlines(inlines: &[Inline], pack: Option<&Pack>, out: &mut String) {
    let mut at_line_start = true;
    for inline in inlines {
        if at_line_start
            && let Inline::Text { text, marks } = inline
            && !marks.code
            && !marks.bold
            && !marks.italic
            && !marks.strike
            && !marks.underline
            && !marks.superscript
            && !marks.subscript
            && !marks.small_caps
            && marks.color.is_none()
        {
            escape_typst_line_start(text, out);
            at_line_start = false;
            continue;
        }
        emit_inline(inline, pack, out);
        at_line_start = matches!(inline, Inline::LineBreak);
    }
}

fn escape_typst_line_start(text: &str, out: &mut String) {
    let trimmed_start = text.trim_start_matches([' ', '\t']);
    let leading_ws = &text[..text.len() - trimmed_start.len()];
    if trimmed_start.starts_with('=')
        || trimmed_start.starts_with("- ")
        || trimmed_start.starts_with("+ ")
        || trimmed_start == "-"
        || trimmed_start == "+"
    {
        out.push_str(leading_ws);
        let first = trimmed_start.chars().next().unwrap();
        out.push('\\');
        out.push(first);
        escape_typst_text(&trimmed_start[first.len_utf8()..], out);
        return;
    }
    let digits = trimmed_start
        .bytes()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits > 0 && trimmed_start[digits..].starts_with(". ") {
        out.push_str(leading_ws);
        out.push_str(&trimmed_start[..digits]);
        out.push_str("\\.");
        escape_typst_text(&trimmed_start[digits + 1..], out);
        return;
    }
    escape_typst_text(text, out);
}

fn emit_inlines(inlines: &[Inline], pack: Option<&Pack>, out: &mut String) {
    for inline in inlines {
        emit_inline(inline, pack, out);
    }
}

fn emit_inline(inline: &Inline, pack: Option<&Pack>, out: &mut String) {
    match inline {
        Inline::Text { text, marks } => emit_marked_text(text, marks, out),
        Inline::LineBreak => out.push_str(" \\\n"),
        Inline::Reference { label } => {
            let _ = write!(out, "@{label}");
        }
        Inline::Link { target, content } => match target {
            LinkTarget::Url(url) => {
                let _ = write!(out, "#link(\"{}\")[", escape_typst_string(url));
                emit_inlines(content, pack, out);
                out.push(']');
            }
            LinkTarget::Label(lbl) | LinkTarget::Bookmark(lbl) => {
                let _ = write!(out, "#link(<{lbl}>)[");
                emit_inlines(content, pack, out);
                out.push(']');
            }
        },
        Inline::Footnote { content } => {
            out.push_str("#footnote[");
            for (idx, blk) in content.iter().enumerate() {
                if idx > 0 {
                    out.push_str("\n\n");
                }
                match blk {
                    Block::Paragraph { content, .. } => emit_paragraph_inlines(content, pack, out),
                    other => {
                        let mut inner = String::new();
                        emit_block(other, pack, &mut inner);
                        out.push_str(inner.trim_end());
                    }
                }
            }
            out.push(']');
        }
        Inline::Math { math } => {
            let expr = omml_to_typst(&math.omml);
            let _ = write!(out, "${expr}$");
        }
        Inline::Image { image } => {
            out.push('#');
            emit_image_expr(image, out);
        }
        Inline::Field { result, .. } => {
            escape_typst_text(result, out);
        }
        Inline::Raw { .. } => {}
    }
}

fn emit_marked_text(text: &str, marks: &Marks, out: &mut String) {
    if text.is_empty() {
        return;
    }
    if marks.code {
        // Typst uses single backticks for inline raw text without backticks,
        // and does NOT support Markdown's two-backtick delimiter (` `` ` is an
        // empty raw element in Typst). For any text containing backticks or
        // newlines, emit `#raw("...")` which represents arbitrary raw strings
        // unambiguously.
        if !text.contains('`') && !text.contains('\n') && !text.contains('\r') {
            out.push('`');
            out.push_str(text);
            out.push('`');
        } else {
            let _ = write!(out, "#raw(\"{}\")", escape_typst_string(text));
        }
        return;
    }

    let mut inner = String::new();
    escape_typst_text(text, &mut inner);

    if marks.small_caps {
        inner = format!("#smallcaps[{inner}]");
    }
    if marks.superscript {
        inner = format!("#super[{inner}]");
    } else if marks.subscript {
        inner = format!("#sub[{inner}]");
    }
    if marks.strike {
        inner = format!("#strike[{inner}]");
    }
    if marks.underline {
        inner = format!("#underline[{inner}]");
    }
    if let Some(c) = &marks.color {
        inner = format!("#text(fill: rgb(\"#{}\"))[{inner}]", c.hex());
    }
    if marks.italic {
        inner = format!("#emph[{inner}]");
    }
    if marks.bold {
        inner = format!("#strong[{inner}]");
    }
    out.push_str(&inner);
}

fn escape_typst_text(text: &str, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '\\' | '#' | '$' | '*' | '_' | '`' | '<' | '>' | '@' | '[' | ']' | '~' | '/' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
}

fn escape_typst_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out
}

/// Converts OMML (`m:oMath`) to Typst math, returning `None` if the expression
/// uses an OMML construct that cannot be represented faithfully.
pub(crate) fn try_omml_to_typst(omml: &str) -> Option<String> {
    let wrapped = if omml.contains("xmlns:m=") {
        omml.to_string()
    } else {
        format!("<root xmlns:m=\"{M}\">{omml}</root>")
    };
    let tree = Tree::parse(wrapped.into_bytes()).ok()?;
    let mut out = String::new();
    if !omml_node(&tree, tree.root_element(), &mut out) {
        return None;
    }
    Some(out.trim().to_string())
}

/// Lightweight OMML (`m:oMath`) to Typst math converter.
pub(crate) fn omml_to_typst(omml: &str) -> String {
    try_omml_to_typst(omml).unwrap_or_default()
}

fn omml_attr(tree: &Tree, node: NodeId, local: &str) -> Option<String> {
    tree.attribute(node, Some(M), local)
        .ok()
        .flatten()
        .map(|v| v.into_owned())
}

fn omml_on_off(tree: &Tree, node: NodeId) -> bool {
    match omml_attr(tree, node, "val") {
        None => true,
        Some(v) => !(v == "0" || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("off")),
    }
}

fn omml_node(tree: &Tree, node: NodeId, out: &mut String) -> bool {
    let Ok(kind) = tree.kind(node) else {
        return false;
    };
    if matches!(kind, NodeKind::Text | NodeKind::CData) {
        if let Ok(Some(t)) = tree.text(node) {
            out.push_str(&t);
        }
        return true;
    }
    if kind != NodeKind::Element {
        return true;
    }
    let Ok(Some(name)) = tree.name(node) else {
        return true;
    };
    if name.namespace == Some(M) {
        match name.local {
            "f" => {
                let is_no_bar = tree
                    .child(node, Some(M), "fPr")
                    .ok()
                    .flatten()
                    .and_then(|pr| tree.child(pr, Some(M), "type").ok().flatten())
                    .and_then(|t| omml_attr(tree, t, "val"))
                    .is_some_and(|v| v == "noBar");
                if let (Ok(Some(num)), Ok(Some(den))) = (
                    tree.child(node, Some(M), "num"),
                    tree.child(node, Some(M), "den"),
                ) {
                    if is_no_bar {
                        out.push_str("binom(");
                        if !omml_children(tree, num, out) {
                            return false;
                        }
                        out.push_str(", ");
                        if !omml_children(tree, den, out) {
                            return false;
                        }
                        out.push(')');
                    } else {
                        out.push('(');
                        if !omml_children(tree, num, out) {
                            return false;
                        }
                        out.push_str(")/(");
                        if !omml_children(tree, den, out) {
                            return false;
                        }
                        out.push(')');
                    }
                    return true;
                }
            }
            "sSup" => {
                if let (Ok(Some(e)), Ok(Some(sup))) = (
                    tree.child(node, Some(M), "e"),
                    tree.child(node, Some(M), "sup"),
                ) {
                    if !omml_children(tree, e, out) {
                        return false;
                    }
                    out.push_str("^(");
                    if !omml_children(tree, sup, out) {
                        return false;
                    }
                    out.push(')');
                    return true;
                }
            }
            "sSub" => {
                if let (Ok(Some(e)), Ok(Some(sub))) = (
                    tree.child(node, Some(M), "e"),
                    tree.child(node, Some(M), "sub"),
                ) {
                    if !omml_children(tree, e, out) {
                        return false;
                    }
                    out.push_str("_(");
                    if !omml_children(tree, sub, out) {
                        return false;
                    }
                    out.push(')');
                    return true;
                }
            }
            "sSubSup" => {
                if let (Ok(Some(e)), Ok(Some(sub)), Ok(Some(sup))) = (
                    tree.child(node, Some(M), "e"),
                    tree.child(node, Some(M), "sub"),
                    tree.child(node, Some(M), "sup"),
                ) {
                    if !omml_children(tree, e, out) {
                        return false;
                    }
                    out.push_str("_(");
                    if !omml_children(tree, sub, out) {
                        return false;
                    }
                    out.push_str(")^(");
                    if !omml_children(tree, sup, out) {
                        return false;
                    }
                    out.push(')');
                    return true;
                }
            }
            "rad" => {
                let deg_hidden = tree
                    .child(node, Some(M), "radPr")
                    .ok()
                    .flatten()
                    .and_then(|pr| tree.child(pr, Some(M), "degHide").ok().flatten())
                    .is_some_and(|dh| omml_on_off(tree, dh));
                let mut deg_str = String::new();
                if !deg_hidden
                    && let Ok(Some(deg)) = tree.child(node, Some(M), "deg")
                    && !omml_children(tree, deg, &mut deg_str)
                {
                    return false;
                }
                if let Ok(Some(e)) = tree.child(node, Some(M), "e") {
                    let deg_trimmed = deg_str.trim();
                    if deg_trimmed.is_empty() {
                        out.push_str("sqrt(");
                        if !omml_children(tree, e, out) {
                            return false;
                        }
                        out.push(')');
                    } else {
                        out.push_str("root(");
                        out.push_str(deg_trimmed);
                        out.push_str(", ");
                        if !omml_children(tree, e, out) {
                            return false;
                        }
                        out.push(')');
                    }
                    return true;
                }
            }
            "d" => {
                let mut beg = "(".to_string();
                let mut end = ")".to_string();
                let mut sep = ", ".to_string();
                if let Ok(Some(dpr)) = tree.child(node, Some(M), "dPr") {
                    if let Ok(Some(b)) = tree.child(dpr, Some(M), "begChr")
                        && let Some(v) = omml_attr(tree, b, "val")
                    {
                        beg = v;
                    }
                    if let Ok(Some(e)) = tree.child(dpr, Some(M), "endChr")
                        && let Some(v) = omml_attr(tree, e, "val")
                    {
                        end = v;
                    }
                    if let Ok(Some(s)) = tree.child(dpr, Some(M), "sepChr")
                        && let Some(v) = omml_attr(tree, s, "val")
                    {
                        sep = format!("{v} ");
                    }
                }
                let use_lr = !beg.is_empty() && !end.is_empty() && (beg != "(" || end != ")");
                if use_lr {
                    out.push_str("lr(");
                }
                out.push_str(&beg);
                if let Ok(children) = tree.children(node) {
                    let mut first = true;
                    for ch in children {
                        if tree
                            .name(ch)
                            .ok()
                            .flatten()
                            .is_some_and(|n| n.namespace == Some(M) && n.local == "e")
                        {
                            if !first {
                                out.push_str(&sep);
                            }
                            if !omml_children(tree, ch, out) {
                                return false;
                            }
                            first = false;
                        }
                    }
                }
                out.push_str(&end);
                if use_lr {
                    out.push(')');
                }
                return true;
            }
            "nary" => {
                let chr = tree
                    .child(node, Some(M), "naryPr")
                    .ok()
                    .flatten()
                    .and_then(|pr| tree.child(pr, Some(M), "chr").ok().flatten())
                    .and_then(|c| omml_attr(tree, c, "val"))
                    .unwrap_or_else(|| "∫".to_string());
                let op = match chr.as_str() {
                    "∑" => "sum",
                    "∏" => "product",
                    "∫" => "integral",
                    "∬" => "integral.double",
                    "∭" => "integral.triple",
                    "∮" => "integral.cont",
                    other => other,
                };
                out.push_str(op);
                if let Ok(Some(sub)) = tree.child(node, Some(M), "sub") {
                    let mut s = String::new();
                    if !omml_children(tree, sub, &mut s) {
                        return false;
                    }
                    if !s.trim().is_empty() {
                        let _ = write!(out, "_({})", s.trim());
                    }
                }
                if let Ok(Some(sup)) = tree.child(node, Some(M), "sup") {
                    let mut s = String::new();
                    if !omml_children(tree, sup, &mut s) {
                        return false;
                    }
                    if !s.trim().is_empty() {
                        let _ = write!(out, "^({})", s.trim());
                    }
                }
                if let Ok(Some(e)) = tree.child(node, Some(M), "e") {
                    out.push(' ');
                    if !omml_children(tree, e, out) {
                        return false;
                    }
                }
                return true;
            }
            "acc" => {
                let chr = tree
                    .child(node, Some(M), "accPr")
                    .ok()
                    .flatten()
                    .and_then(|pr| tree.child(pr, Some(M), "chr").ok().flatten())
                    .and_then(|c| omml_attr(tree, c, "val"))
                    .unwrap_or_else(|| "\u{0302}".to_string());
                let fn_name = match chr.as_str() {
                    "\u{0302}" | "^" => "hat",
                    "\u{0303}" | "~" => "tilde",
                    "\u{0304}" | "\u{00AF}" => "macron",
                    "\u{0307}" => "dot",
                    "\u{0308}" => "dot.double",
                    "\u{20D7}" | "\u{2192}" => "arrow",
                    _ => return false,
                };
                if let Ok(Some(e)) = tree.child(node, Some(M), "e") {
                    let _ = write!(out, "{fn_name}(");
                    if !omml_children(tree, e, out) {
                        return false;
                    }
                    out.push(')');
                    return true;
                }
            }
            "bar" => {
                let pos = tree
                    .child(node, Some(M), "barPr")
                    .ok()
                    .flatten()
                    .and_then(|pr| tree.child(pr, Some(M), "pos").ok().flatten())
                    .and_then(|p| omml_attr(tree, p, "val"))
                    .unwrap_or_else(|| "top".to_string());
                if let Ok(Some(e)) = tree.child(node, Some(M), "e") {
                    if pos == "bot" {
                        out.push_str("underline(");
                    } else {
                        out.push_str("overline(");
                    }
                    if !omml_children(tree, e, out) {
                        return false;
                    }
                    out.push(')');
                    return true;
                }
            }
            "m" => {
                out.push_str("mat(");
                if let Ok(rows) = tree.children(node) {
                    let mut first_row = true;
                    for mr in rows {
                        if !tree
                            .name(mr)
                            .ok()
                            .flatten()
                            .is_some_and(|n| n.namespace == Some(M) && n.local == "mr")
                        {
                            continue;
                        }
                        if !first_row {
                            out.push_str("; ");
                        }
                        first_row = false;
                        if let Ok(cells) = tree.children(mr) {
                            let mut first_cell = true;
                            for cell in cells {
                                if !tree
                                    .name(cell)
                                    .ok()
                                    .flatten()
                                    .is_some_and(|n| n.namespace == Some(M) && n.local == "e")
                                {
                                    continue;
                                }
                                if !first_cell {
                                    out.push_str(", ");
                                }
                                first_cell = false;
                                if !omml_children(tree, cell, out) {
                                    return false;
                                }
                            }
                        }
                    }
                }
                out.push(')');
                return true;
            }
            "func" => {
                if let (Ok(Some(fname)), Ok(Some(e))) = (
                    tree.child(node, Some(M), "fName"),
                    tree.child(node, Some(M), "e"),
                ) {
                    if !omml_children(tree, fname, out) {
                        return false;
                    }
                    out.push('(');
                    if !omml_children(tree, e, out) {
                        return false;
                    }
                    out.push(')');
                    return true;
                }
            }
            "eqArr" | "box" | "borderBox" | "phant" | "groupChr" | "limLow" | "limUpp" | "sPre" => {
                return false;
            }
            "rPr" | "fPr" | "sSupPr" | "sSubPr" | "sSubSupPr" | "radPr" | "dPr" | "naryPr"
            | "accPr" | "barPr" | "mPr" | "funcPr" | "ctrlPr" => {
                return true;
            }
            _ => {}
        }
    }
    omml_children(tree, node, out)
}

fn omml_children(tree: &Tree, node: NodeId, out: &mut String) -> bool {
    if let Ok(children) = tree.children(node) {
        for ch in children {
            if !omml_node(tree, ch, out) {
                return false;
            }
        }
    }
    true
}
