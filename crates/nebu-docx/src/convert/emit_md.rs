//! Emits Tabellion's `Content` model as clean, pandoc-compatible Markdown.

use std::fmt::Write as _;

use crate::content::{Align, Block, Cell, Content, Inline, LinkTarget, List, Marks, Source, Table};

use super::emit_typst::omml_to_typst;

/// Renders `content` as clean pandoc-compatible Markdown.
pub fn to_markdown(content: &Content) -> String {
    let mut emitter = MdEmitter {
        out: String::new(),
        footnotes: Vec::new(),
    };

    for (idx, block) in content.blocks.iter().enumerate() {
        if idx > 0 {
            emitter.out.push('\n');
        }
        emitter.emit_block(block);
        if !emitter.out.ends_with('\n') {
            emitter.out.push('\n');
        }
    }

    if !emitter.footnotes.is_empty() {
        emitter.out.push('\n');
        let notes = std::mem::take(&mut emitter.footnotes);
        for (n, body) in notes {
            let _ = writeln!(emitter.out, "[^{n}]: {body}");
        }
    }

    emitter.out
}

struct MdEmitter {
    out: String,
    footnotes: Vec<(usize, String)>,
}

impl MdEmitter {
    fn emit_block(&mut self, block: &Block) {
        match block {
            Block::Heading {
                level,
                content,
                label,
            } => {
                for _ in 0..(*level).clamp(1, 6) {
                    self.out.push('#');
                }
                self.out.push(' ');
                let mut line = String::new();
                self.emit_inlines(content, &mut line, false);
                self.out.push_str(&line);
                if let Some(lbl) = label {
                    let _ = write!(self.out, " {{#{lbl}}}");
                }
                self.out.push('\n');
            }
            Block::Paragraph { style, content, .. } => {
                let is_quote = style.as_deref().is_some_and(|s| {
                    s.eq_ignore_ascii_case("quote") || s.eq_ignore_ascii_case("block text")
                });
                let mut line = String::new();
                self.emit_inlines(content, &mut line, false);
                if is_quote {
                    for l in line.lines() {
                        let _ = writeln!(self.out, "> {l}");
                    }
                    if line.is_empty() {
                        self.out.push_str(">\n");
                    }
                } else {
                    self.out.push_str(&line);
                    self.out.push('\n');
                }
            }
            Block::List(list) => {
                self.emit_list(list, 0);
            }
            Block::Table(table) => {
                self.emit_table(table);
            }
            Block::Figure {
                image,
                caption,
                label,
            } => {
                let path = match &image.source {
                    Source::File(p) => p.as_str(),
                    Source::Data(_) => "image.png",
                };
                let mut cap = String::new();
                self.emit_inlines(caption, &mut cap, false);
                let _ = write!(self.out, "![{cap}]({path})");
                if let Some(lbl) = label {
                    let _ = write!(self.out, "{{#{lbl}}}");
                }
                self.out.push('\n');
            }
            Block::Image { image } => {
                let path = match &image.source {
                    Source::File(p) => p.as_str(),
                    Source::Data(_) => "image.png",
                };
                let alt = image.alt.as_deref().unwrap_or("");
                let _ = writeln!(self.out, "![{}]({path})", escape_md_text(alt, false));
            }
            Block::Equation { math, label } => {
                let expr = omml_to_typst(&math.omml);
                let _ = write!(self.out, "$$ {expr} $$");
                if let Some(lbl) = label {
                    let _ = write!(self.out, " {{#{lbl}}}");
                }
                self.out.push('\n');
            }
            Block::PageBreak => {
                self.out.push_str("---\n");
            }
            Block::Keep { id } => {
                let _ = writeln!(self.out, "<!-- tabellion:keep {id} -->");
            }
            Block::Raw { .. } => {
                self.out.push_str("<!-- tabellion:raw -->\n");
            }
        }
    }

    fn emit_list(&mut self, list: &List, indent: usize) {
        for (idx, item) in list.items.iter().enumerate() {
            for _ in 0..indent {
                self.out.push_str("  ");
            }
            if list.ordered {
                let _ = write!(self.out, "{}. ", idx + 1);
            } else {
                self.out.push_str("- ");
            }
            let mut line = String::new();
            self.emit_inlines(&item.content, &mut line, false);
            self.out.push_str(&line);
            self.out.push('\n');
            if let Some(sub) = &item.list {
                self.emit_list(sub, indent + 1);
            }
        }
    }

    fn emit_table(&mut self, table: &Table) {
        if table.rows.is_empty() {
            return;
        }
        // Expand cells onto a flat grid so pipe tables are well-formed even with spans.
        let ncols = table
            .rows
            .iter()
            .map(|r| r.cells.iter().map(|c| c.column_span.max(1)).sum::<usize>())
            .max()
            .unwrap_or(1)
            .max(1);
        let nrows = table.rows.len();
        let mut col_align: Vec<Option<Align>> = vec![None; ncols];
        let mut occupied = vec![vec![false; ncols]; nrows];
        let mut rendered: Vec<Vec<String>> = vec![vec![String::new(); ncols]; nrows];
        for (r, row) in table.rows.iter().enumerate() {
            let mut col = 0usize;
            for cell in &row.cells {
                while col < ncols && occupied[r][col] {
                    col += 1;
                }
                if col >= ncols {
                    break;
                }
                if col_align[col].is_none() && cell.align.is_some() {
                    col_align[col] = cell.align;
                }
                rendered[r][col] = self.render_cell_md(cell);
                let r_end = (r + cell.row_span.max(1)).min(nrows);
                let c_end = (col + cell.column_span.max(1)).min(ncols);
                for occ_row in &mut occupied[r..r_end] {
                    for slot in &mut occ_row[col..c_end] {
                        *slot = true;
                    }
                }
                col += cell.column_span.max(1);
            }
        }

        // First row is header in pipe tables.
        self.out.push('|');
        for cell_txt in &rendered[0] {
            let _ = write!(self.out, " {cell_txt} |");
        }
        self.out.push('\n');

        // Alignment separator row.
        self.out.push('|');
        for a in &col_align {
            let sep = match a {
                Some(Align::Center) => " :---: |",
                Some(Align::Right | Align::Decimal) => " ---: |",
                Some(Align::Left) => " :--- |",
                _ => " --- |",
            };
            self.out.push_str(sep);
        }
        self.out.push('\n');

        // Remaining rows.
        for row_txt in rendered.iter().skip(1) {
            self.out.push('|');
            for cell_txt in row_txt {
                let _ = write!(self.out, " {cell_txt} |");
            }
            self.out.push('\n');
        }

        if table.caption.is_some() || table.label.is_some() {
            self.out.push('\n');
            self.out.push_str(": ");
            if let Some(cap) = &table.caption {
                let mut cap_txt = String::new();
                self.emit_inlines(cap, &mut cap_txt, false);
                self.out.push_str(&cap_txt);
            }
            if let Some(lbl) = &table.label {
                let _ = write!(self.out, " {{#{lbl}}}");
            }
            self.out.push('\n');
        }
    }

    fn render_cell_md(&mut self, cell: &Cell) -> String {
        let mut parts: Vec<String> = Vec::new();
        for blk in &cell.content {
            match blk {
                Block::Paragraph { content, .. } => {
                    let mut s = String::new();
                    self.emit_inlines(content, &mut s, true);
                    parts.push(s);
                }
                _ => {
                    parts.push(String::new());
                }
            }
        }
        parts.join("<br>")
    }

    fn emit_inlines(&mut self, inlines: &[Inline], out: &mut String, in_table: bool) {
        for inline in inlines {
            self.emit_inline(inline, out, in_table);
        }
    }

    fn emit_inline(&mut self, inline: &Inline, out: &mut String, in_table: bool) {
        match inline {
            Inline::Text { text, marks } => emit_md_text(text, marks, out, in_table),
            Inline::LineBreak => {
                if in_table {
                    out.push_str("<br>");
                } else {
                    out.push_str("  \n");
                }
            }
            Inline::Reference { label } => {
                let _ = write!(out, "@{label}");
            }
            Inline::Link { target, content } => {
                let mut label_txt = String::new();
                self.emit_inlines(content, &mut label_txt, in_table);
                match target {
                    LinkTarget::Url(url) => {
                        let _ = write!(out, "[{label_txt}]({url})");
                    }
                    LinkTarget::Label(lbl) | LinkTarget::Bookmark(lbl) => {
                        let _ = write!(out, "[{label_txt}](#{lbl})");
                    }
                }
            }
            Inline::Footnote { content } => {
                let num = self.footnotes.len() + 1;
                let mut body = String::new();
                for (idx, blk) in content.iter().enumerate() {
                    if idx > 0 {
                        body.push(' ');
                    }
                    if let Block::Paragraph { content, .. } = blk {
                        self.emit_inlines(content, &mut body, false);
                    }
                }
                self.footnotes.push((num, body));
                let _ = write!(out, "[^{num}]");
            }
            Inline::Math { math } => {
                let expr = omml_to_typst(&math.omml);
                let _ = write!(out, "${expr}$");
            }
            Inline::Image { image } => {
                let path = match &image.source {
                    Source::File(p) => p.as_str(),
                    Source::Data(_) => "image.png",
                };
                let alt = image.alt.as_deref().unwrap_or("");
                let _ = write!(out, "![{}]({path})", escape_md_text(alt, in_table));
            }
            Inline::Field { result, .. } => {
                out.push_str(&escape_md_text(result, in_table));
            }
            Inline::Raw { .. } => {}
        }
    }
}

fn emit_md_text(text: &str, marks: &Marks, out: &mut String, in_table: bool) {
    if text.is_empty() {
        return;
    }
    if marks.code {
        let max_ticks = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
        let fence = "`".repeat(max_ticks + 1);
        out.push_str(&fence);
        if text.starts_with('`') || text.ends_with('`') {
            out.push(' ');
            if in_table {
                out.push_str(&text.replace('|', "\\|"));
            } else {
                out.push_str(text);
            }
            out.push(' ');
        } else if in_table {
            out.push_str(&text.replace('|', "\\|"));
        } else {
            out.push_str(text);
        }
        out.push_str(&fence);
        return;
    }

    let mut inner = escape_md_text(text, in_table);
    if marks.superscript {
        inner = format!("^{inner}^");
    } else if marks.subscript {
        inner = format!("~{inner}~");
    }
    if marks.strike {
        inner = format!("~~{inner}~~");
    }
    if marks.bold && marks.italic {
        inner = format!("***{inner}***");
    } else if marks.bold {
        inner = format!("**{inner}**");
    } else if marks.italic {
        inner = format!("*{inner}*");
    }
    out.push_str(&inner);
}

fn escape_md_text(text: &str, in_table: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' | '*' | '_' | '`' | '[' | ']' | '<' | '>' | '~' | '^' => {
                out.push('\\');
                out.push(ch);
            }
            '|' if in_table => {
                out.push_str("\\|");
            }
            _ => out.push(ch),
        }
    }
    out
}
