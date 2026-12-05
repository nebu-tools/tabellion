//! Tables: the grid from the spans, a real table style, header rows, and
//! cell formatting as direct formatting over the style.
//!
//! The layout is fixed: the grid columns and each cell have their width in
//! twentieths of a point, and the table is as wide as the text. Word then
//! draws the table as written and does not measure the content to size
//! the columns again, so the table looks the same in every reader and
//! after every save; Word's own `Tables.Add` writes a fixed layout too.

use crate::content::{Align, Block, CellBorders, NumberAlign, Table, VerticalAlign, grid};
use crate::view::{StyleKind, style_key};
use crate::{Document, Error};

use super::roles::{Role, border_xml};
use super::session::{Ctx, Session};
use super::xml::attr;

/// Word's default cell padding, left and right, in points.
const PADDING: f64 = 5.4;

impl Session<'_> {
    pub(crate) fn table(
        &mut self,
        doc: &mut Document,
        t: &Table,
        ctx: &Ctx,
        path: &str,
    ) -> Result<String, Error> {
        let g = grid(t).map_err(|e| Error::Invalid(format!("{path}: {e}")))?;
        let style = match &t.style {
            Some(name) => {
                let defs = self.opts.table_styles.clone();
                self.book
                    .table_style(doc, &defs, name)
                    .map_err(|e| match e {
                        Error::Invalid(m) => Error::Invalid(format!("{path}.style: {m}")),
                        e => e,
                    })?
            }
            None => match self.style_ref(doc, Role::Table)? {
                Some(id) => id,
                None => self
                    .book
                    .find(StyleKind::Table, "Table Grid")
                    .unwrap_or_default(),
            },
        };
        if !self.table_styles.contains(&style) {
            self.table_styles.push(style.clone());
        }
        let mut out = String::new();
        if let Some(c) = &t.caption {
            self.main_only(ctx, &format!("{path}.caption"), "a caption")?;
            let word = self.opts.captions.table.clone();
            out.push_str(&self.caption(doc, ctx, &word, c, t.label.as_deref(), true, path)?);
        }
        // Column widths in twips, summing to the width available.
        let total = (ctx.width * 20.0).round().max(720.0) as i64;
        let weights: Vec<f64> = match &t.widths {
            Some(w) => w.clone(),
            None => vec![1.0; g.columns],
        };
        let sum: f64 = weights.iter().sum();
        if !sum.is_finite() || sum <= 0.0 {
            return Err(Error::Invalid(format!(
                "{path}.widths: the widths add up to no finite total"
            )));
        }
        let mut cols: Vec<i64> = weights
            .iter()
            .map(|w| ((w / sum) * total as f64).floor() as i64)
            .collect();
        let used: i64 = cols.iter().sum();
        if let Some(last) = cols.last_mut() {
            *last += total - used;
        }
        let (aligns, decimal_at) = self.number_aligns(t, &g, &cols);
        let mut x = String::from("<w:tbl><w:tblPr>");
        if !style.is_empty() {
            x.push_str(&format!("<w:tblStyle w:val=\"{}\"/>", attr(&style)));
        }
        x.push_str(&format!(
            "<w:tblW w:w=\"{total}\" w:type=\"dxa\"/><w:tblLayout w:type=\"fixed\"/>"
        ));
        x.push_str(&format!(
            "<w:tblLook w:val=\"{:04X}\" w:firstRow=\"{}\" w:lastRow=\"0\" w:firstColumn=\"{}\" w:lastColumn=\"0\" w:noHBand=\"0\" w:noVBand=\"1\"/>",
            (if t.header_rows > 0 { 0x20 } else { 0 })
                | (if t.first_column { 0x80 } else { 0 })
                | 0x400,
            u8::from(t.header_rows > 0),
            u8::from(t.first_column)
        ));
        x.push_str("</w:tblPr><w:tblGrid>");
        for c in &cols {
            x.push_str(&format!("<w:gridCol w:w=\"{c}\"/>"));
        }
        x.push_str("</w:tblGrid>");
        for r in 0..t.rows.len() {
            crate::cost::tick(1);
            let id = self.para_id(ctx);
            x.push_str(&format!("<w:tr{id}>"));
            if let Some(track) = self.opts.track.clone() {
                let rev = self.ids.revision();
                let header = if r < t.header_rows {
                    "<w:tblHeader/>"
                } else {
                    ""
                };
                x.push_str(&format!(
                    "<w:trPr>{header}<w:ins w:id=\"{rev}\" w:author=\"{}\" w:date=\"{}\"/></w:trPr>",
                    attr(&track.author),
                    attr(&track.date)
                ));
            } else if r < t.header_rows {
                x.push_str("<w:trPr><w:tblHeader/></w:trPr>");
            }
            let mut col = 0;
            while col < g.columns {
                let (owner_row, k) = g.cover[r][col];
                let cell = &t.rows[owner_row].cells[k];
                let start = g.starts[owner_row][k];
                let span = cell.column_span;
                let width: i64 = cols[start..start + span].iter().sum();
                let mut pr = format!("<w:tcW w:w=\"{width}\" w:type=\"dxa\"/>");
                if span > 1 {
                    pr.push_str(&format!("<w:gridSpan w:val=\"{span}\"/>"));
                }
                if cell.row_span > 1 {
                    if owner_row == r {
                        pr.push_str("<w:vMerge w:val=\"restart\"/>");
                    } else {
                        pr.push_str("<w:vMerge/>");
                    }
                }
                if let Some(b) = &cell.borders {
                    pr.push_str(&cell_borders(b));
                }
                if let Some(s) = &cell.shading {
                    pr.push_str(&format!(
                        "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{}\"/>",
                        s.hex()
                    ));
                }
                if let Some(v) = cell.vertical_align {
                    pr.push_str(&format!(
                        "<w:vAlign w:val=\"{}\"/>",
                        match v {
                            VerticalAlign::Top => "top",
                            VerticalAlign::Center => "center",
                            VerticalAlign::Bottom => "bottom",
                        }
                    ));
                }
                x.push_str(&format!("<w:tc><w:tcPr>{pr}</w:tcPr>"));
                if owner_row == r {
                    let cctx = Ctx {
                        in_cell: true,
                        width: (width as f64 / 20.0 - 2.0 * PADDING).max(36.0),
                        text: Role::TableText,
                        align: aligns[owner_row][k],
                        decimal: decimal_at[start],
                        place: "a table cell",
                        ..ctx.clone()
                    };
                    let cp = format!("{path}.rows[{r}].cells[{k}].content");
                    let mut body = String::new();
                    for (i, b) in cell.content.iter().enumerate() {
                        body.push_str(&self.block(doc, b, &cctx, &format!("{cp}[{i}]"))?);
                    }
                    if !matches!(
                        cell.content.last(),
                        Some(
                            Block::Paragraph { .. }
                                | Block::Heading { .. }
                                | Block::List(_)
                                | Block::Image { .. }
                                | Block::Equation { .. }
                                | Block::Figure { .. }
                        )
                    ) {
                        // A cell ends with a paragraph.
                        let props = match self.style_ref(doc, Role::TableText)? {
                            Some(s) => {
                                vec![("pStyle", format!("<w:pStyle w:val=\"{}\"/>", attr(&s)))]
                            }
                            None => vec![],
                        };
                        body.push_str(&self.paragraph_xml(&cctx, props, ""));
                    }
                    x.push_str(&body);
                } else {
                    let p = self.paragraph_xml(ctx, vec![], "");
                    x.push_str(&p);
                }
                x.push_str("</w:tc>");
                col = start + span;
            }
            x.push_str("</w:tr>");
        }
        x.push_str("</w:tbl>");
        out.push_str(&x);
        Ok(out)
    }
}

impl Session<'_> {
    /// Each cell's alignment, with the numbers of body rows aligned as the
    /// table's style definition asks, and the decimal tab stop of each
    /// column that has cells aligned on the decimal mark.
    ///
    /// Word puts a decimal tab on the decimal symbol of the reader's
    /// Windows region settings, not on the mark the document uses: in a
    /// Word that reads "," as the decimal symbol, `1,500.25` stands on
    /// its comma. So a column whose numbers all have the same number of
    /// digits after their decimal mark is aligned right, which puts the
    /// marks under one another in every Word; only a column whose numbers
    /// differ there gets the tab stop. The decimal mark of a column is
    /// read from its numbers: the later of `.` and `,` where a number has
    /// both, the other one where a number has one of them twice, else the
    /// one there is.
    fn number_aligns(
        &self,
        t: &Table,
        g: &crate::content::Grid,
        cols: &[i64],
    ) -> (Vec<Vec<Option<Align>>>, Vec<Option<i64>>) {
        let def = t.style.as_ref().and_then(|name| {
            self.opts
                .table_styles
                .iter()
                .find(|d| style_key(&d.name) == style_key(name))
        });
        let numbers = def.and_then(|d| d.numbers);
        let size = def.and_then(|d| d.size).unwrap_or(11.0);
        let mut aligns: Vec<Vec<Option<Align>>> = Vec::with_capacity(t.rows.len());
        // The texts of each column's cells aligned on the decimal mark.
        let mut decimal: Vec<Vec<(usize, usize, String)>> = vec![Vec::new(); g.columns];
        for (r, row) in t.rows.iter().enumerate() {
            let mut out = Vec::with_capacity(row.cells.len());
            for (k, cell) in row.cells.iter().enumerate() {
                let text = plain_text(&cell.content);
                let mut align = cell.align;
                if align.is_none()
                    && r >= t.header_rows
                    && let (Some(n), Some(text)) = (numbers, &text)
                    && is_number(text)
                {
                    align = Some(match n {
                        NumberAlign::Right => Align::Right,
                        NumberAlign::Decimal => Align::Decimal,
                    });
                }
                if align == Some(Align::Decimal) && cell.column_span == 1 {
                    let col = g.starts[r][k];
                    decimal[col].push((r, k, text.unwrap_or_default()));
                }
                out.push(align);
            }
            aligns.push(out);
        }
        // A digit is about half the size wide.
        let digit = size * 0.55 * 20.0;
        let padding = (PADDING * 20.0) as i64;
        let mut decimal_at = vec![None; g.columns];
        for (c, cells) in decimal.iter().enumerate() {
            if cells.is_empty() {
                continue;
            }
            // Text that is no number, such as a mark for a missing value,
            // goes where the numbers go and decides nothing.
            let numbers = cells
                .iter()
                .map(|(_, _, t)| t.as_str())
                .filter(|t| is_number(t));
            let mark = decimal_mark(numbers.clone());
            let parts: Vec<(usize, usize)> = numbers.map(|t| split_at_mark(t, mark)).collect();
            if parts
                .iter()
                .all(|p| p.1 == parts.first().map_or(0, |f| f.1))
            {
                for (r, k, _) in cells {
                    aligns[*r][*k] = Some(Align::Right);
                }
                continue;
            }
            // The stop stands so that the widest fraction ends at the
            // cell's padding, and moves right if the widest whole part
            // would not fit before it.
            let width = cols.get(c).copied().unwrap_or(0) - 2 * padding;
            let tail = parts.iter().map(|p| p.1).max().unwrap_or(0);
            let head = parts.iter().map(|p| p.0).max().unwrap_or(0);
            let at = width - ((tail as f64 + 0.5) * digit).round() as i64;
            let needed = ((head as f64 + 0.5) * digit).round() as i64;
            decimal_at[c] = Some(at.max(needed).min(width).max(0));
        }
        (aligns, decimal_at)
    }
}

/// The decimal mark of a column's numbers: the later of `.` and `,`
/// where a number has both, the other one where a number has one of them
/// twice, else the one there is, else `.`.
fn decimal_mark<'t>(texts: impl Iterator<Item = &'t str> + Clone) -> char {
    for t in texts.clone() {
        if let (Some(p), Some(c)) = (t.rfind('.'), t.rfind(',')) {
            return if p > c { '.' } else { ',' };
        }
    }
    for t in texts.clone() {
        if t.matches('.').count() > 1 {
            return ',';
        }
        if t.matches(',').count() > 1 {
            return '.';
        }
    }
    if texts.clone().any(|t| t.contains(',')) {
        return ',';
    }
    '.'
}

/// The characters before and after the decimal mark.
fn split_at_mark(text: &str, mark: char) -> (usize, usize) {
    let t = text.trim();
    match t.rfind(mark) {
        Some(i) => (t[..i].chars().count(), t[i + 1..].chars().count()),
        None => (t.chars().count(), 0),
    }
}

/// The text of a cell that holds one paragraph of plain text.
fn plain_text(content: &[Block]) -> Option<String> {
    let [Block::Paragraph { content, .. }] = content else {
        return None;
    };
    let mut out = String::new();
    for i in content {
        match i {
            crate::content::Inline::Text { text, .. } => out.push_str(text),
            _ => return None,
        }
    }
    Some(out)
}

/// Whether text reads as a number: digits with an optional sign, decimal
/// mark, thousands marks and a trailing per cent.
pub(crate) fn is_number(text: &str) -> bool {
    let t = text.trim();
    let t = t
        .strip_prefix(['-', '+', '\u{2212}'])
        .unwrap_or(t)
        .trim_end_matches('%')
        .trim_end();
    !t.is_empty()
        && t.chars().any(|c| c.is_ascii_digit())
        && t.chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit() || c == '.' || c == ',')
        && t.chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | ' ' | '\u{a0}' | '\u{202f}'))
}

fn cell_borders(b: &CellBorders) -> String {
    let mut x = String::from("<w:tcBorders>");
    for (side, s) in [
        ("top", &b.top),
        ("left", &b.left),
        ("bottom", &b.bottom),
        ("right", &b.right),
    ] {
        if let Some(s) = s {
            x.push_str(&border_xml(side, s));
        }
    }
    x.push_str("</w:tcBorders>");
    x
}
