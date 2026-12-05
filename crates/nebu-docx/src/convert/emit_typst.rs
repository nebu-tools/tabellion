//! Emits Tabellion's `Content` model as clean, valid Typst source.

use std::fmt::Write as _;

use crate::content::{
    Align, Block, Cell, Content, Image, Inline, LinkTarget, List, Marks, Source, Table,
};
use crate::pack::Pack;
use crate::xml::{NodeId, NodeKind, Tree};

const M: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";

/// Renders `content` as clean, readable Typst source in the pack's vocabulary.
pub fn to_typst(content: &Content, _pack: Option<&Pack>) -> String {
    let mut out = String::new();
    for (idx, block) in content.blocks.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        emit_block(block, &mut out);
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

fn emit_block(block: &Block, out: &mut String) {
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
            emit_inlines(content, out);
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
            let is_quote = style.as_deref().is_some_and(|s| {
                s.eq_ignore_ascii_case("quote") || s.eq_ignore_ascii_case("block text")
            });
            if is_quote {
                out.push_str("#quote(block: true)[");
                emit_inlines(content, out);
                out.push_str("]\n");
            } else if let Some(a) = align
                && !matches!(a, Align::Left | Align::Justify)
            {
                let _ = write!(out, "#align({})[", typst_align(*a));
                emit_inlines(content, out);
                out.push_str("]\n");
            } else {
                emit_inlines(content, out);
                out.push('\n');
            }
        }
        Block::List(list) => {
            emit_list(list, 0, out);
        }
        Block::Table(table) => {
            emit_table(table, out);
        }
        Block::Figure {
            image,
            caption,
            label,
        } => {
            out.push_str("#figure(\n  ");
            emit_image_expr(image, out);
            out.push_str(",\n  caption: [");
            emit_inlines(caption, out);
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

fn emit_list(list: &List, indent: usize, out: &mut String) {
    let marker = if list.ordered { "+ " } else { "- " };
    for item in &list.items {
        for _ in 0..indent {
            out.push_str("  ");
        }
        out.push_str(marker);
        emit_inlines(&item.content, out);
        out.push('\n');
        if let Some(sub) = &item.list {
            emit_list(sub, indent + 1, out);
        }
    }
}

fn emit_table(table: &Table, out: &mut String) {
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
                emit_cell(cell, out);
                out.push_str(",\n");
            }
        }
        let _ = writeln!(out, "{indent}  ),");
    }

    for row in table.rows.iter().skip(table.header_rows) {
        for cell in &row.cells {
            let _ = write!(out, "{indent}  ");
            emit_cell(cell, out);
            out.push_str(",\n");
        }
    }

    let _ = write!(out, "{indent})");
    if has_figure {
        out.push_str(",\n");
        if let Some(cap) = &table.caption {
            out.push_str("  caption: [");
            emit_inlines(cap, out);
            out.push_str("],\n");
        }
        out.push(')');
        if let Some(lbl) = &table.label {
            let _ = write!(out, " <{lbl}>");
        }
    }
    out.push('\n');
}

fn emit_cell(cell: &Cell, out: &mut String) {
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
            Block::Paragraph { content, .. } => emit_inlines(content, out),
            other => {
                let mut inner = String::new();
                emit_block(other, &mut inner);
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

fn emit_inlines(inlines: &[Inline], out: &mut String) {
    for inline in inlines {
        emit_inline(inline, out);
    }
}

fn emit_inline(inline: &Inline, out: &mut String) {
    match inline {
        Inline::Text { text, marks } => emit_marked_text(text, marks, out),
        Inline::LineBreak => out.push_str(" \\\n"),
        Inline::Reference { label } => {
            let _ = write!(out, "@{label}");
        }
        Inline::Link { target, content } => match target {
            LinkTarget::Url(url) => {
                let _ = write!(out, "#link(\"{}\")[", escape_typst_string(url));
                emit_inlines(content, out);
                out.push(']');
            }
            LinkTarget::Label(lbl) | LinkTarget::Bookmark(lbl) => {
                let _ = write!(out, "#link(<{lbl}>)[");
                emit_inlines(content, out);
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
                    Block::Paragraph { content, .. } => emit_inlines(content, out),
                    other => {
                        let mut inner = String::new();
                        emit_block(other, &mut inner);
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
        let max_ticks = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
        let fence = "`".repeat(max_ticks + 1);
        out.push_str(&fence);
        if text.starts_with('`') || text.ends_with('`') {
            out.push(' ');
            out.push_str(text);
            out.push(' ');
        } else {
            out.push_str(text);
        }
        out.push_str(&fence);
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

/// Lightweight OMML (`m:oMath`) to Typst math converter.
pub(crate) fn omml_to_typst(omml: &str) -> String {
    let wrapped = if omml.contains("xmlns:m=") {
        omml.to_string()
    } else {
        format!("<root xmlns:m=\"{M}\">{omml}</root>")
    };
    let Ok(tree) = Tree::parse(wrapped.into_bytes()) else {
        return String::new();
    };
    let mut out = String::new();
    omml_node(&tree, tree.root_element(), &mut out);
    out.trim().to_string()
}

fn omml_node(tree: &Tree, node: NodeId, out: &mut String) {
    let Ok(kind) = tree.kind(node) else {
        return;
    };
    if matches!(kind, NodeKind::Text | NodeKind::CData) {
        if let Ok(Some(t)) = tree.text(node) {
            out.push_str(&t);
        }
        return;
    }
    if kind != NodeKind::Element {
        return;
    }
    let Ok(Some(name)) = tree.name(node) else {
        return;
    };
    if name.namespace == Some(M) {
        match name.local {
            "f" => {
                if let (Ok(Some(num)), Ok(Some(den))) = (
                    tree.child(node, Some(M), "num"),
                    tree.child(node, Some(M), "den"),
                ) {
                    out.push('(');
                    omml_children(tree, num, out);
                    out.push_str(")/(");
                    omml_children(tree, den, out);
                    out.push(')');
                    return;
                }
            }
            "sSup" => {
                if let (Ok(Some(e)), Ok(Some(sup))) = (
                    tree.child(node, Some(M), "e"),
                    tree.child(node, Some(M), "sup"),
                ) {
                    omml_children(tree, e, out);
                    out.push_str("^(");
                    omml_children(tree, sup, out);
                    out.push(')');
                    return;
                }
            }
            "sSub" => {
                if let (Ok(Some(e)), Ok(Some(sub))) = (
                    tree.child(node, Some(M), "e"),
                    tree.child(node, Some(M), "sub"),
                ) {
                    omml_children(tree, e, out);
                    out.push_str("_(");
                    omml_children(tree, sub, out);
                    out.push(')');
                    return;
                }
            }
            "sSubSup" => {
                if let (Ok(Some(e)), Ok(Some(sub)), Ok(Some(sup))) = (
                    tree.child(node, Some(M), "e"),
                    tree.child(node, Some(M), "sub"),
                    tree.child(node, Some(M), "sup"),
                ) {
                    omml_children(tree, e, out);
                    out.push_str("_(");
                    omml_children(tree, sub, out);
                    out.push_str(")^(");
                    omml_children(tree, sup, out);
                    out.push(')');
                    return;
                }
            }
            "rad" => {
                if let Ok(Some(e)) = tree.child(node, Some(M), "e") {
                    out.push_str("sqrt(");
                    omml_children(tree, e, out);
                    out.push(')');
                    return;
                }
            }
            "d" => {
                out.push('(');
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
                                out.push_str(", ");
                            }
                            omml_children(tree, ch, out);
                            first = false;
                        }
                    }
                }
                out.push(')');
                return;
            }
            "rPr" | "fPr" | "sSupPr" | "sSubPr" | "sSubSupPr" | "radPr" | "dPr" | "ctrlPr" => {
                return;
            }
            _ => {}
        }
    }
    omml_children(tree, node, out);
}

fn omml_children(tree: &Tree, node: NodeId, out: &mut String) {
    if let Ok(children) = tree.children(node) {
        for ch in children {
            omml_node(tree, ch, out);
        }
    }
}
