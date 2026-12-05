//! Zero-dependency pandoc-compatible Markdown parser into Tabellion's `Content`
//! model, enforcing [`ContentLimits`].

use std::collections::HashMap;

use crate::Error;
use crate::content::{
    Align, Block, Cell, Content, ContentLimits, Image, Inline, LinkTarget, List, ListItem, Marks,
    Row, Source, Table,
};

/// Parses pandoc-compatible Markdown into [`Content`], enforcing `limits`.
pub fn from_markdown(md: &str, limits: &ContentLimits) -> Result<Content, Error> {
    if md.len() > limits.max_bytes {
        return Err(Error::Invalid(format!(
            "markdown input is {} bytes, more than ContentLimits::max_bytes ({})",
            md.len(),
            limits.max_bytes
        )));
    }

    let normalized = md.replace("\r\n", "\n").replace('\r', "\n");
    let raw_lines: Vec<&str> = normalized.lines().collect();

    // Pass 1: collect footnote definitions (`[^id]: ...`) and strip them from body lines.
    let (body_lines, footnotes) = extract_footnote_defs(&raw_lines);

    let mut parser = MdParser {
        limits,
        footnotes,
        items: 0,
        depth: 0,
    };

    let blocks = parser.parse_blocks(&body_lines)?;
    let content = Content {
        blocks,
        table_styles: Vec::new(),
    };
    content.check(limits)?;
    Ok(content)
}

fn extract_footnote_defs<'a>(lines: &[&'a str]) -> (Vec<&'a str>, HashMap<String, String>) {
    let mut kept = Vec::with_capacity(lines.len());
    let mut defs: HashMap<String, String> = HashMap::new();
    let mut i = 0;
    let mut in_fence: Option<(char, usize)> = None;

    while i < lines.len() {
        let line = lines[i];
        if let Some((fc, flen)) = in_fence {
            kept.push(line);
            if is_closing_fence(line, fc, flen) {
                in_fence = None;
            }
            i += 1;
            continue;
        }
        if let Some((fc, flen)) = opening_fence(line) {
            in_fence = Some((fc, flen));
            kept.push(line);
            i += 1;
            continue;
        }
        if let Some((id, rest)) = parse_footnote_def_start(line) {
            let mut body = rest.trim().to_string();
            i += 1;
            while i < lines.len() {
                let next = lines[i];
                if let Some(cont) = next
                    .strip_prefix("    ")
                    .or_else(|| next.strip_prefix('\t'))
                {
                    if !body.is_empty() {
                        body.push('\n');
                    }
                    body.push_str(cont.trim_end());
                    i += 1;
                } else if next.trim().is_empty()
                    && i + 1 < lines.len()
                    && (lines[i + 1].starts_with("    ") || lines[i + 1].starts_with('\t'))
                {
                    body.push('\n');
                    i += 1;
                } else {
                    break;
                }
            }
            defs.insert(id.to_string(), body);
        } else {
            kept.push(line);
            i += 1;
        }
    }

    (kept, defs)
}

fn parse_footnote_def_start(line: &str) -> Option<(&str, &str)> {
    let rest = line.strip_prefix("[^")?;
    let end = rest.find("]:")?;
    let id = &rest[..end];
    if id.is_empty() || id.chars().any(char::is_whitespace) {
        return None;
    }
    Some((id, &rest[end + 2..]))
}

struct MdParser<'l> {
    limits: &'l ContentLimits,
    footnotes: HashMap<String, String>,
    items: usize,
    depth: usize,
}

impl MdParser<'_> {
    fn count_item(&mut self) -> Result<(), Error> {
        self.items += 1;
        if self.items > self.limits.max_items {
            return Err(Error::Invalid(format!(
                "markdown content exceeds ContentLimits::max_items ({})",
                self.limits.max_items
            )));
        }
        Ok(())
    }

    fn descend<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T, Error>) -> Result<T, Error> {
        if self.depth >= self.limits.max_depth {
            return Err(Error::Invalid(format!(
                "markdown nesting exceeds ContentLimits::max_depth ({})",
                self.limits.max_depth
            )));
        }
        self.depth += 1;
        let res = f(self);
        self.depth -= 1;
        res
    }

    fn parse_blocks(&mut self, lines: &[&str]) -> Result<Vec<Block>, Error> {
        self.descend(|this| {
            let mut blocks = Vec::new();
            let mut i = 0;

            while i < lines.len() {
                let line = lines[i];
                let trimmed = line.trim();

                if trimmed.is_empty() {
                    i += 1;
                    continue;
                }

                // Keep comment: `<!-- tabellion:keep p:1A2B3C4D -->`
                if let Some(id) = parse_keep_comment(trimmed) {
                    this.count_item()?;
                    blocks.push(Block::Keep { id: id.to_string() });
                    i += 1;
                    continue;
                }

                // Fenced code block
                if let Some((fc, flen)) = opening_fence(line) {
                    i += 1;
                    let mut code_lines = Vec::new();
                    while i < lines.len() && !is_closing_fence(lines[i], fc, flen) {
                        code_lines.push(lines[i]);
                        i += 1;
                    }
                    if i < lines.len() {
                        i += 1; // consume closing fence
                    }
                    this.count_item()?;
                    let text = code_lines.join("\n");
                    let marks = Marks {
                        code: true,
                        ..Marks::default()
                    };
                    blocks.push(Block::Paragraph {
                        style: None,
                        align: None,
                        content: vec![Inline::Text { text, marks }],
                    });
                    continue;
                }

                // ATX heading
                if let Some((level, raw_text)) = parse_atx_heading(trimmed) {
                    this.count_item()?;
                    let (body, label) = strip_trailing_label(raw_text);
                    let content = this.parse_inlines(body, &Marks::default())?;
                    blocks.push(Block::Heading {
                        level,
                        content,
                        label,
                    });
                    i += 1;
                    continue;
                }

                // Horizontal rule (`---`, `***`, `___`)
                if is_horizontal_rule(trimmed) {
                    this.count_item()?;
                    blocks.push(Block::Raw {
                        xml: "<w:p><w:pPr><w:pBdr><w:bottom w:val=\"single\" w:sz=\"6\" w:space=\"1\" w:color=\"auto\"/></w:pBdr></w:pPr></w:p>".to_string(),
                    });
                    i += 1;
                    continue;
                }

                // Block quote (`> ...`)
                if trimmed.starts_with('>') {
                    let mut quote_lines = Vec::new();
                    while i < lines.len() {
                        let t = lines[i].trim_start();
                        if let Some(rest) = t.strip_prefix('>') {
                            quote_lines.push(rest.strip_prefix(' ').unwrap_or(rest));
                            i += 1;
                        } else {
                            break;
                        }
                    }
                    let inner = this.parse_blocks(&quote_lines)?;
                    for blk in inner {
                        match blk {
                            Block::Paragraph {
                                style,
                                align,
                                mut content,
                            } => {
                                italicize_inlines(&mut content);
                                blocks.push(Block::Paragraph {
                                    style,
                                    align,
                                    content,
                                });
                            }
                            other => blocks.push(other),
                        }
                    }
                    continue;
                }

                // Pipe table: header row + separator row on next line
                if i + 1 < lines.len()
                    && line.contains('|')
                    && let Some(aligns) = parse_table_separator(lines[i + 1])
                {
                    let (tbl, next_i) = this.parse_table(lines, i, &aligns)?;
                    this.count_item()?;
                    blocks.push(Block::Table(tbl));
                    i = next_i;
                    continue;
                }

                // Unordered or ordered list
                if parse_list_item(line).is_some() {
                    let (lists, next_i) = this.parse_list(lines, i)?;
                    for list in lists {
                        this.count_item()?;
                        blocks.push(Block::List(list));
                    }
                    i = next_i;
                    continue;
                }

                // Standalone image / figure line: `![caption](path){#label}`
                if let Some(fig_or_img) = this.try_parse_standalone_image(trimmed)? {
                    this.count_item()?;
                    blocks.push(fig_or_img);
                    i += 1;
                    continue;
                }

                // Paragraph: accumulate until blank line or start of another block construct.
                let mut para_lines: Vec<&str> = vec![line];
                i += 1;
                while i < lines.len() {
                    let next = lines[i];
                    let nt = next.trim();
                    if nt.is_empty()
                        || opening_fence(next).is_some()
                        || parse_atx_heading(nt).is_some()
                        || is_horizontal_rule(nt)
                        || nt.starts_with('>')
                        || parse_list_item(next).is_some()
                        || parse_keep_comment(nt).is_some()
                        || (i + 1 < lines.len()
                            && next.contains('|')
                            && parse_table_separator(lines[i + 1]).is_some())
                    {
                        break;
                    }
                    para_lines.push(next);
                    i += 1;
                }

                this.count_item()?;
                let content = this.parse_paragraph_lines(&para_lines)?;
                blocks.push(Block::Paragraph {
                    style: None,
                    align: None,
                    content,
                });
            }

            Ok(blocks)
        })
    }

    fn parse_paragraph_lines(&mut self, lines: &[&str]) -> Result<Vec<Inline>, Error> {
        let mut out = Vec::new();
        for (idx, line) in lines.iter().enumerate() {
            let hard_break = line.ends_with("  ") || line.ends_with('\\');
            let clean = if let Some(s) = line.strip_suffix('\\') {
                s
            } else {
                line.trim_end()
            };
            let clean = clean.trim_start();
            let inlines = self.parse_inlines(clean, &Marks::default())?;
            out.extend(inlines);
            if idx + 1 < lines.len() {
                if hard_break {
                    out.push(Inline::LineBreak);
                } else {
                    push_text_coalesced(&mut out, " ", Marks::default());
                }
            }
        }
        Ok(out)
    }

    fn try_parse_standalone_image(&mut self, trimmed: &str) -> Result<Option<Block>, Error> {
        if !trimmed.starts_with("![") {
            return Ok(None);
        }
        let (body, label) = strip_trailing_label(trimmed);
        let Some((alt, path, title, rest)) = parse_image_at(body) else {
            return Ok(None);
        };
        if !rest.trim().is_empty() {
            return Ok(None);
        }
        let image = Image {
            source: Source::File(path),
            fallback: None,
            width: None,
            height: None,
            alt: if alt.is_empty() {
                None
            } else {
                Some(alt.to_string())
            },
            title,
        };
        if !alt.is_empty() || label.is_some() {
            let caption = self.parse_inlines(alt, &Marks::default())?;
            Ok(Some(Block::Figure {
                image,
                caption,
                label,
            }))
        } else {
            Ok(Some(Block::Image { image }))
        }
    }

    fn parse_table(
        &mut self,
        lines: &[&str],
        start: usize,
        aligns: &[Option<Align>],
    ) -> Result<(Table, usize), Error> {
        let ncols = aligns.len();
        let mut rows = Vec::new();

        // Header row
        let header_cells = split_table_row(lines[start], ncols);
        rows.push(self.build_table_row(&header_cells, aligns)?);

        let mut i = start + 2; // skip header + separator
        while i < lines.len() {
            let trimmed = lines[i].trim();
            if trimmed.is_empty() || !trimmed.contains('|') {
                break;
            }
            let cells = split_table_row(lines[i], ncols);
            rows.push(self.build_table_row(&cells, aligns)?);
            i += 1;
        }

        // Optional pandoc table caption (`: Caption {#label}`) after blank line or immediately.
        let mut caption = None;
        let mut label = None;
        let mut cap_idx = i;
        if cap_idx < lines.len() && lines[cap_idx].trim().is_empty() {
            cap_idx += 1;
        }
        if cap_idx < lines.len()
            && let Some(rest) = lines[cap_idx].trim().strip_prefix(": ")
        {
            let (cap_body, lbl) = strip_trailing_label(rest);
            caption = Some(self.parse_inlines(cap_body, &Marks::default())?);
            label = lbl;
            i = cap_idx + 1;
        }

        Ok((
            Table {
                rows,
                header_rows: 1,
                first_column: false,
                style: None,
                widths: None,
                caption,
                label,
            },
            i,
        ))
    }

    fn build_table_row(
        &mut self,
        cells: &[String],
        aligns: &[Option<Align>],
    ) -> Result<Row, Error> {
        let mut row_cells = Vec::with_capacity(cells.len());
        for (idx, raw) in cells.iter().enumerate() {
            self.count_item()?;
            let align = aligns.get(idx).copied().flatten();
            let content = self.parse_inlines(raw.trim(), &Marks::default())?;
            row_cells.push(Cell {
                content: vec![Block::Paragraph {
                    style: None,
                    align,
                    content,
                }],
                row_span: 1,
                column_span: 1,
                align,
                vertical_align: None,
                shading: None,
                borders: None,
            });
        }
        Ok(Row { cells: row_cells })
    }

    fn parse_list(&mut self, lines: &[&str], start: usize) -> Result<(Vec<List>, usize), Error> {
        let mut flat: Vec<(usize, bool, Vec<Inline>)> = Vec::new();
        let first = parse_list_item(lines[start]).expect("checked by caller");
        let base_indent = first.indent;
        let base_ordered = first.ordered;
        let mut i = start;

        while i < lines.len() {
            let line = lines[i];
            if line.trim().is_empty() {
                break;
            }
            let Some(item) = parse_list_item(line) else {
                break;
            };
            if item.indent == base_indent && !flat.is_empty() && item.ordered != base_ordered {
                break;
            }
            self.count_item()?;
            let inlines = self.parse_inlines(item.text.trim(), &Marks::default())?;
            flat.push((item.indent, item.ordered, inlines));
            i += 1;
        }

        let mut lists = Vec::new();
        let mut pos = 0;
        while pos < flat.len() {
            let cur_indent = flat[pos].0;
            let list = build_md_list(&flat, &mut pos, cur_indent, 0, self.limits.max_depth)?;
            lists.push(list);
        }
        Ok((lists, i))
    }

    fn parse_inlines(&mut self, input: &str, marks: &Marks) -> Result<Vec<Inline>, Error> {
        self.descend(|this| {
            let mut out = Vec::new();
            let bytes = input.as_bytes();
            let mut i = 0;

            while i < bytes.len() {
                // Backslash escape
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    let rest = &input[i + 1..];
                    if let Some(ch) = rest.chars().next()
                        && ch.is_ascii_punctuation()
                    {
                        push_text_coalesced(&mut out, &ch.to_string(), marks.clone());
                        i += 1 + ch.len_utf8();
                        continue;
                    }
                }

                // Inline code (`...` or ``...``): closing backtick run must have
                // exact length `ticks` (never a prefix of a longer run).
                if bytes[i] == b'`' {
                    let ticks = bytes[i..].iter().take_while(|&&b| b == b'`').count();
                    let mut j = i + ticks;
                    let mut found_end = None;
                    while j < bytes.len() {
                        if bytes[j] == b'`' {
                            let run = bytes[j..].iter().take_while(|&&b| b == b'`').count();
                            if run == ticks {
                                found_end = Some(j);
                                break;
                            }
                            j += run;
                        } else {
                            j += 1;
                        }
                    }
                    if let Some(end_idx) = found_end {
                        let code_raw = &input[i + ticks..end_idx];
                        let code = if code_raw.len() >= 2
                            && code_raw.starts_with(' ')
                            && code_raw.ends_with(' ')
                            && code_raw.trim() != ""
                        {
                            &code_raw[1..code_raw.len() - 1]
                        } else {
                            code_raw
                        };
                        let mut m = marks.clone();
                        m.code = true;
                        push_text_coalesced(&mut out, code, m);
                        i = end_idx + ticks;
                        continue;
                    }
                    // No matching closing run: emit all `ticks` literal backticks.
                    push_text_coalesced(&mut out, &input[i..i + ticks], marks.clone());
                    i += ticks;
                    continue;
                }

                // Inline image: `![alt](path "title")`
                if input[i..].starts_with("![")
                    && let Some((alt, path, title, rest)) = parse_image_at(&input[i..])
                {
                    this.count_item()?;
                    let consumed = input[i..].len() - rest.len();
                    out.push(Inline::Image {
                        image: Image {
                            source: Source::File(path),
                            fallback: None,
                            width: None,
                            height: None,
                            alt: if alt.is_empty() {
                                None
                            } else {
                                Some(alt.to_string())
                            },
                            title,
                        },
                    });
                    i += consumed;
                    continue;
                }

                // Footnote reference: `[^id]`
                if input[i..].starts_with("[^")
                    && let Some(end) = input[i + 2..].find(']')
                {
                    let id = &input[i + 2..i + 2 + end];
                    if !id.is_empty()
                        && !id.chars().any(char::is_whitespace)
                        && let Some(body) = this.footnotes.get(id).cloned()
                    {
                        this.count_item()?;
                        let fn_inlines = this.parse_inlines(&body, &Marks::default())?;
                        out.push(Inline::Footnote {
                            content: vec![Block::Paragraph {
                                style: None,
                                align: None,
                                content: fn_inlines,
                            }],
                        });
                        i += 2 + end + 1;
                        continue;
                    }
                }

                // Inline footnote: `^[text]`
                if input[i..].starts_with("^[")
                    && let Some(end) = find_matching_bracket(&input[i + 1..])
                {
                    this.count_item()?;
                    let body = &input[i + 2..i + 1 + end];
                    let fn_inlines = this.parse_inlines(body, &Marks::default())?;
                    out.push(Inline::Footnote {
                        content: vec![Block::Paragraph {
                            style: None,
                            align: None,
                            content: fn_inlines,
                        }],
                    });
                    i += 1 + end + 1;
                    continue;
                }

                // Link: `[text](url)`
                if bytes[i] == b'['
                    && let Some((text_part, target_part, consumed)) = parse_link_at(&input[i..])
                {
                    this.count_item()?;
                    let inner = this.parse_inlines(text_part, marks)?;
                    let target = if let Some(lbl) = target_part.strip_prefix('#') {
                        LinkTarget::Label(lbl.to_string())
                    } else {
                        LinkTarget::Url(target_part)
                    };
                    out.push(Inline::Link {
                        target,
                        content: inner,
                    });
                    i += consumed;
                    continue;
                }

                // Bold+italic: `***...***` or `___...___`
                if (input[i..].starts_with("***") || input[i..].starts_with("___"))
                    && let Some(end) = find_delim(&input[i + 3..], &input[i..i + 3])
                {
                    let mut m = marks.clone();
                    m.bold = true;
                    m.italic = true;
                    let inner = this.parse_inlines(&input[i + 3..i + 3 + end], &m)?;
                    out.extend(inner);
                    i += 3 + end + 3;
                    continue;
                }

                // Bold: `**...**` or `__...__`
                if (input[i..].starts_with("**") || input[i..].starts_with("__"))
                    && let Some(end) = find_delim(&input[i + 2..], &input[i..i + 2])
                {
                    let mut m = marks.clone();
                    m.bold = true;
                    let inner = this.parse_inlines(&input[i + 2..i + 2 + end], &m)?;
                    out.extend(inner);
                    i += 2 + end + 2;
                    continue;
                }

                // Strikethrough: `~~...~~`
                if input[i..].starts_with("~~")
                    && let Some(end) = find_delim(&input[i + 2..], "~~")
                {
                    let mut m = marks.clone();
                    m.strike = true;
                    let inner = this.parse_inlines(&input[i + 2..i + 2 + end], &m)?;
                    out.extend(inner);
                    i += 2 + end + 2;
                    continue;
                }

                // Italic: `*...*` or `_..._`
                if (bytes[i] == b'*' || bytes[i] == b'_')
                    && !(bytes[i] == b'_'
                        && i > 0
                        && input[..i].chars().last().is_some_and(char::is_alphanumeric))
                    && let Some(end) = find_single_delim(&input[i + 1..], bytes[i])
                {
                    let mut m = marks.clone();
                    m.italic = true;
                    let inner = this.parse_inlines(&input[i + 1..i + 1 + end], &m)?;
                    out.extend(inner);
                    i += 1 + end + 1;
                    continue;
                }

                // Superscript: `^...^` (without spaces inside)
                if bytes[i] == b'^'
                    && let Some(end) = find_delim(&input[i + 1..], "^")
                    && !input[i + 1..i + 1 + end].contains(' ')
                {
                    let mut m = marks.clone();
                    m.superscript = true;
                    let inner = this.parse_inlines(&input[i + 1..i + 1 + end], &m)?;
                    out.extend(inner);
                    i += 1 + end + 1;
                    continue;
                }

                // Subscript: `~...~` (without spaces inside)
                if bytes[i] == b'~'
                    && !input[i..].starts_with("~~")
                    && let Some(end) = find_delim(&input[i + 1..], "~")
                    && !input[i + 1..i + 1 + end].contains(' ')
                {
                    let mut m = marks.clone();
                    m.subscript = true;
                    let inner = this.parse_inlines(&input[i + 1..i + 1 + end], &m)?;
                    out.extend(inner);
                    i += 1 + end + 1;
                    continue;
                }

                // Cross-reference: `@label` (not preceded by alphanumeric, so emails stay intact)
                if bytes[i] == b'@'
                    && (i == 0
                        || !input[..i]
                            .chars()
                            .last()
                            .is_some_and(|c| c.is_alphanumeric() || c == '_'))
                {
                    let rest = &input[i + 1..];
                    let len = rest
                        .char_indices()
                        .take_while(|&(idx, c)| {
                            if idx == 0 {
                                c.is_alphabetic()
                            } else {
                                c.is_alphanumeric() || c == '_' || c == '-'
                            }
                        })
                        .last()
                        .map(|(idx, c)| idx + c.len_utf8())
                        .unwrap_or(0);
                    if len > 0 && rest[..len].chars().count() <= 35 && rest[..len].contains('-') {
                        this.count_item()?;
                        out.push(Inline::Reference {
                            label: rest[..len].to_string(),
                        });
                        i += 1 + len;
                        continue;
                    }
                }

                // Plain character
                let ch = input[i..].chars().next().unwrap();
                push_text_coalesced(&mut out, &ch.to_string(), marks.clone());
                i += ch.len_utf8();
            }

            Ok(out)
        })
    }
}

fn italicize_inlines(inlines: &mut [Inline]) {
    for inl in inlines {
        match inl {
            Inline::Text { marks, .. } => marks.italic = true,
            Inline::Link { content, .. } => italicize_inlines(content),
            _ => {}
        }
    }
}

fn push_text_coalesced(out: &mut Vec<Inline>, text: &str, marks: Marks) {
    if text.is_empty() {
        return;
    }
    if let Some(Inline::Text {
        text: prev,
        marks: prev_marks,
    }) = out.last_mut()
        && *prev_marks == marks
    {
        prev.push_str(text);
    } else {
        out.push(Inline::Text {
            text: text.to_string(),
            marks,
        });
    }
}

fn parse_keep_comment(trimmed: &str) -> Option<&str> {
    let rest = trimmed.strip_prefix("<!--")?.strip_suffix("-->")?.trim();
    let id = rest.strip_prefix("tabellion:keep")?.trim();
    if id.is_empty() { None } else { Some(id) }
}

fn opening_fence(line: &str) -> Option<(char, usize)> {
    let t = line.trim_start();
    let ch = t.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let len = t.chars().take_while(|&c| c == ch).count();
    if len >= 3 { Some((ch, len)) } else { None }
}

fn is_closing_fence(line: &str, ch: char, min_len: usize) -> bool {
    let t = line.trim();
    t.len() >= min_len && t.chars().all(|c| c == ch)
}

fn parse_atx_heading(trimmed: &str) -> Option<(u8, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let mut text = rest.trim();
    // Strip optional closing `###`
    let stripped = text.trim_end_matches('#');
    if stripped.len() < text.len() && (stripped.is_empty() || stripped.ends_with(' ')) {
        text = stripped.trim_end();
    }
    Some((hashes as u8, text))
}

fn strip_trailing_label(s: &str) -> (&str, Option<String>) {
    let t = s.trim_end();
    if let Some(open) = t.rfind("{#")
        && t.ends_with('}')
    {
        let lbl = &t[open + 2..t.len() - 1];
        if !lbl.is_empty()
            && lbl.chars().count() <= 35
            && lbl.chars().next().is_some_and(|c| c.is_alphabetic())
            && lbl
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
        {
            return (t[..open].trim_end(), Some(lbl.to_string()));
        }
    }
    (t, None)
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let no_space: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    if no_space.len() < 3 {
        return false;
    }
    let first = no_space.chars().next().unwrap();
    matches!(first, '-' | '*' | '_') && no_space.chars().all(|c| c == first)
}

fn parse_table_separator(line: &str) -> Option<Vec<Option<Align>>> {
    let t = line.trim();
    if !t.contains('-') || !t.contains('|') {
        return None;
    }
    let inner = t.strip_prefix('|').unwrap_or(t);
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let mut aligns = Vec::new();
    for part in inner.split('|') {
        let p = part.trim();
        if p.is_empty() {
            return None;
        }
        let left = p.starts_with(':');
        let right = p.ends_with(':');
        let core = p.trim_start_matches(':').trim_end_matches(':');
        if core.is_empty() || !core.chars().all(|c| c == '-') {
            return None;
        }
        let align = match (left, right) {
            (true, true) => Some(Align::Center),
            (true, false) => Some(Align::Left),
            (false, true) => Some(Align::Right),
            (false, false) => None,
        };
        aligns.push(align);
    }
    if aligns.is_empty() {
        None
    } else {
        Some(aligns)
    }
}

fn split_table_row(line: &str, ncols: usize) -> Vec<String> {
    let t = line.trim();
    let inner = t.strip_prefix('|').unwrap_or(t);
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek() == Some(&'|') {
            cur.push('|');
            chars.next();
        } else if c == '|' {
            cells.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    cells.push(cur);
    cells.resize(ncols, String::new());
    cells
}

struct ParsedListItem<'a> {
    indent: usize,
    ordered: bool,
    text: &'a str,
}

fn parse_list_item(line: &str) -> Option<ParsedListItem<'_>> {
    let indent = line
        .chars()
        .take_while(|&c| c == ' ' || c == '\t')
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum();
    let rest = line.trim_start();
    // Unordered: `- `, `* `, `+ `
    if let Some(after) = rest
        .strip_prefix("- ")
        .or_else(|| rest.strip_prefix("* "))
        .or_else(|| rest.strip_prefix("+ "))
    {
        return Some(ParsedListItem {
            indent,
            ordered: false,
            text: after,
        });
    }
    // Ordered: `1. ` or `1) `
    let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 && digits <= 9 {
        let after_digits = &rest[digits..];
        if let Some(after) = after_digits
            .strip_prefix(". ")
            .or_else(|| after_digits.strip_prefix(") "))
        {
            return Some(ParsedListItem {
                indent,
                ordered: true,
                text: after,
            });
        }
    }
    None
}

fn build_md_list(
    flat: &[(usize, bool, Vec<Inline>)],
    pos: &mut usize,
    indent: usize,
    depth: usize,
    max_depth: usize,
) -> Result<List, Error> {
    if depth >= max_depth {
        return Err(Error::Invalid(format!(
            "markdown list nesting exceeds ContentLimits::max_depth ({max_depth})"
        )));
    }
    let ordered = flat.get(*pos).is_some_and(|f| f.1);
    let mut items: Vec<ListItem> = Vec::new();
    while *pos < flat.len() {
        let (ind, item_ordered, _) = &flat[*pos];
        if *ind < indent {
            break;
        }
        if *ind == indent && *item_ordered != ordered {
            break;
        }
        if *ind > indent {
            if items.last().is_some_and(|last| last.list.is_some()) {
                break;
            }
            let sub = build_md_list(flat, pos, *ind, depth + 1, max_depth)?;
            if let Some(last) = items.last_mut() {
                last.list = Some(Box::new(sub));
            } else {
                items.push(ListItem {
                    content: Vec::new(),
                    list: Some(Box::new(sub)),
                });
            }
            continue;
        }
        let content = flat[*pos].2.clone();
        *pos += 1;
        let sub = if *pos < flat.len() && flat[*pos].0 > indent {
            Some(Box::new(build_md_list(
                flat,
                pos,
                flat[*pos].0,
                depth + 1,
                max_depth,
            )?))
        } else {
            None
        };
        items.push(ListItem { content, list: sub });
    }
    Ok(List { ordered, items })
}

/// Parses `(destination [title])` starting immediately after the opening `(`.
/// Supports angle-bracket destinations `<...>`, balanced parentheses in bare
/// destinations, backslash-escaped punctuation, and optional `"..."`, `'...'`,
/// or `(...)` titles. Returns `(destination, title, bytes_consumed_including_close_paren)`.
fn parse_dest_and_title(after_open_paren: &str) -> Option<(String, Option<String>, usize)> {
    let bytes = after_open_paren.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }

    let mut dest = String::new();
    if bytes[i] == b'<' {
        i += 1;
        let mut closed = false;
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                let next = after_open_paren[i + 1..].chars().next()?;
                if next.is_ascii_punctuation() {
                    dest.push(next);
                    i += 1 + next.len_utf8();
                    continue;
                }
            }
            if bytes[i] == b'>' {
                i += 1;
                closed = true;
                break;
            }
            if bytes[i] == b'\n' || bytes[i] == b'<' {
                return None;
            }
            let ch = after_open_paren[i..].chars().next()?;
            dest.push(ch);
            i += ch.len_utf8();
        }
        if !closed {
            return None;
        }
    } else {
        let mut paren_depth = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\\' && i + 1 < bytes.len() {
                let next = after_open_paren[i + 1..].chars().next()?;
                if next.is_ascii_punctuation() {
                    dest.push(next);
                    i += 1 + next.len_utf8();
                    continue;
                }
            }
            if b.is_ascii_whitespace() || b < 0x20 {
                break;
            }
            if b == b'(' {
                paren_depth += 1;
                dest.push('(');
                i += 1;
                continue;
            }
            if b == b')' {
                if paren_depth == 0 {
                    break;
                }
                paren_depth -= 1;
                dest.push(')');
                i += 1;
                continue;
            }
            let ch = after_open_paren[i..].chars().next()?;
            dest.push(ch);
            i += ch.len_utf8();
        }
    }

    let ws_start = i;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let had_ws = i > ws_start;

    let mut title = None;
    if had_ws && i < bytes.len() && matches!(bytes[i], b'"' | b'\'' | b'(') {
        let close = match bytes[i] {
            b'"' => b'"',
            b'\'' => b'\'',
            b'(' => b')',
            _ => unreachable!(),
        };
        i += 1;
        let mut t = String::new();
        let mut closed = false;
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                let next = after_open_paren[i + 1..].chars().next()?;
                if next.is_ascii_punctuation() {
                    t.push(next);
                    i += 1 + next.len_utf8();
                    continue;
                }
            }
            if bytes[i] == close {
                i += 1;
                closed = true;
                break;
            }
            let ch = after_open_paren[i..].chars().next()?;
            t.push(ch);
            i += ch.len_utf8();
        }
        if !closed {
            return None;
        }
        title = Some(t);
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
    }

    if i >= bytes.len() || bytes[i] != b')' {
        return None;
    }
    Some((dest, title, i + 1))
}

fn parse_image_at(s: &str) -> Option<(&str, String, Option<String>, &str)> {
    let rest = s.strip_prefix("![")?;
    let close_bracket = find_matching_bracket(&s[1..])?;
    let alt = &rest[..close_bracket - 1];
    let after_bracket = &s[1 + close_bracket + 1..];
    let after_paren = after_bracket.strip_prefix('(')?;
    let (path, title, consumed_paren) = parse_dest_and_title(after_paren)?;
    if path.is_empty() {
        return None;
    }
    Some((alt, path, title, &after_paren[consumed_paren..]))
}

fn parse_link_at(s: &str) -> Option<(&str, String, usize)> {
    let close_bracket = find_matching_bracket(s)?;
    let text = &s[1..close_bracket];
    let after_bracket = &s[close_bracket + 1..];
    let after_paren = after_bracket.strip_prefix('(')?;
    let (url, _title, consumed_paren) = parse_dest_and_title(after_paren)?;
    let consumed = close_bracket + 1 + 1 + consumed_paren;
    Some((text, url, consumed))
}

fn find_matching_bracket(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'[') {
        return None;
    }
    let mut depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'[' {
            depth += 1;
        } else if bytes[i] == b']' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn find_delim(s: &str, delim: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let db = delim.as_bytes();
    let mut i = 0;
    while i + db.len() <= bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if &bytes[i..i + db.len()] == db && i > 0 {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_single_delim(s: &str, ch: u8) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == ch {
            // Skip doubled delimiter (`**` / `__`)
            if i + 1 < bytes.len() && bytes[i + 1] == ch {
                i += 2;
                continue;
            }
            if i > 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}
