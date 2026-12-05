//! Typst tables to content tables, from the grid Typst resolves.
//!
//! Realisation synthesises a table's `CellGrid`: every cell at its final
//! position with its spans, fill and stroke on each side, whether these
//! came from `x` and `y`, a fill or stroke function, a cell's own fields,
//! or `table.hline` and `table.vline`. The mapping reads that grid, so a
//! table comes out in Word where Typst draws it.

use nebu_docx::content::{
    Align, Block, Border, Cell, CellBorders, LineStyle, Row, Table, TableStyleDef,
};
use typst_library::foundations::{Content, Packed, StyleChain};
use typst_library::introspection::TagElem;
use typst_library::layout::grid::resolve::{CellGrid, Entry, Line};
use typst_library::layout::{Abs, AlignElem, Sizing};
use typst_library::model::{TableCell, TableElem};
use typst_library::visualize::{DashPattern, Stroke};

use typst_utils::Numeric;

use crate::Error;
use crate::map::{Ctx, Mapper, hex_color};

impl<'a> Mapper<'_, 'a, '_> {
    /// A table. With `styled`, the table came from `styled-table`: it takes
    /// that table style, and the fills and lines that `styled-table` drew
    /// for Typst's own output are left to the style.
    pub(crate) fn table(
        &mut self,
        c: &'a Content,
        table: &'a Packed<TableElem>,
        s: StyleChain<'a>,
        ctx: &Ctx<'a>,
        styled: Option<(&TableStyleDef, StyleChain<'a>)>,
    ) -> Result<Table, Error> {
        let Some(grid) = table.grid.as_ref() else {
            return Err(self.unsupported(c.span(), "a table Typst did not resolve"));
        };
        let grid: &'a CellGrid = grid;
        let width = grid.non_gutter_column_count();
        let height = grid.non_gutter_row_count();
        if grid.has_gutter {
            self.warn(c.span(), "the gutter between cells is left out");
        }
        if grid.footer.is_some() {
            self.warn(
                c.span(),
                "a table footer is written as ordinary rows at the end",
            );
        }
        let mut header_rows = grid
            .headers
            .first()
            .map(|h| if h.range.start == 0 { h.range.end } else { 0 })
            .unwrap_or(0);
        if grid.headers.len() > 1 {
            self.warn(c.span(), "only the first table header repeats in Word");
        }
        // Cells are read with the styles outside `styled-table`'s own set
        // rules, so the look it draws for Typst does not become direct
        // formatting.
        let (cell_styles, cell_ctx) = match styled {
            Some((_, outside)) => (
                outside,
                Ctx {
                    marks: ctx.marks.clone(),
                    base: outside,
                },
            ),
            None => (
                s,
                Ctx {
                    marks: ctx.marks.clone(),
                    base: ctx.base,
                },
            ),
        };
        // Typst has resolved the grid; count its cells and rows before
        // mapping any of them.
        self.count(c.span(), grid.entries.len().saturating_add(height))?;
        let mut rows: Vec<Row> = (0..height).map(|_| Row { cells: Vec::new() }).collect();
        for (i, entry) in grid.entries.iter().enumerate() {
            let Entry::Cell(cell) = entry else { continue };
            let (x, y) = (i % width, i / width);
            let body: &'a Content = match cell.body.to_packed::<TableCell>() {
                Some(inner) => &inner.body,
                None => &cell.body,
            };
            let blocks = self.cell_blocks(body, cell_styles, &cell_ctx)?;
            let mut out = Cell::new(blocks);
            out.column_span = cell.colspan.get();
            out.row_span = cell.rowspan.get();
            out.align = match cell.body.to_packed::<TableCell>() {
                Some(inner) => match inner.align.get(cell_styles) {
                    typst_library::foundations::Smart::Custom(a) => horizontal(a),
                    typst_library::foundations::Smart::Auto => None,
                },
                None => None,
            }
            .or_else(|| self.cell_align(body, cell_styles));
            if styled.is_none() {
                if let Some(fill) = &cell.fill {
                    out.shading = Some(self.color(c.span(), fill)?);
                }
                let mut borders = CellBorders {
                    top: self.border(c, cell.stroke.top.as_deref())?,
                    bottom: self.border(c, cell.stroke.bottom.as_deref())?,
                    left: self.border(c, cell.stroke.left.as_deref())?,
                    right: self.border(c, cell.stroke.right.as_deref())?,
                };
                self.lines(c, grid, x, y, &cell_span(cell), &mut borders)?;
                if borders != CellBorders::default() {
                    out.borders = Some(borders);
                }
            }
            if let Some(row) = rows.get_mut(y) {
                row.cells.push(out);
            }
        }
        let style = match styled {
            Some((def, _)) => {
                if header_rows == 0 {
                    header_rows = 1.min(height);
                }
                if !self.table_styles.iter().any(|d| d.name == def.name) {
                    self.table_styles.push(def.clone());
                }
                Some(def.name.clone())
            }
            None => None,
        };
        Ok(Table {
            rows,
            header_rows,
            first_column: false,
            style,
            widths: widths(&grid.cols, width),
            caption: None,
            label: None,
        })
    }

    /// The blocks of a cell; an empty cell holds none.
    fn cell_blocks(
        &mut self,
        body: &'a Content,
        s: StyleChain<'a>,
        ctx: &Ctx<'a>,
    ) -> Result<Vec<Block>, Error> {
        self.flow(body, s, ctx)
    }

    /// The alignment Typst gives a cell's text, where it is not the start.
    fn cell_align(&mut self, body: &'a Content, s: StyleChain<'a>) -> Option<Align> {
        let pairs = self.realize(body, s).ok()?;
        let (_, styles) = pairs.iter().find(|(c, _)| !c.is::<TagElem>())?;
        match styles.get(AlignElem::alignment).x()? {
            typst_library::layout::HAlignment::Center => Some(Align::Center),
            typst_library::layout::HAlignment::Right | typst_library::layout::HAlignment::End => {
                Some(Align::Right)
            }
            _ => None,
        }
    }

    /// A Typst stroke as a cell border.
    fn border(
        &mut self,
        c: &Content,
        stroke: Option<&Stroke<Abs>>,
    ) -> Result<Option<Border>, Error> {
        let Some(stroke) = stroke else {
            return Ok(None);
        };
        stroke_border(self, c, stroke).map(Some)
    }

    /// The table's lines that run along a cell's sides.
    fn lines(
        &mut self,
        c: &Content,
        grid: &CellGrid,
        x: usize,
        y: usize,
        span: &(usize, usize),
        borders: &mut CellBorders,
    ) -> Result<(), Error> {
        let (cols, rows) = *span;
        let covers = |line: &Line, from: usize, len: usize| {
            let end = line.end.map(|e| e.get()).unwrap_or(usize::MAX);
            line.start < from + len && end > from
        };
        for (index, side) in [(y, 0), (y + rows, 1)] {
            if let Some(lines) = grid.hlines.get(index) {
                for line in lines.iter().filter(|l| covers(l, x, cols)) {
                    let border = match &line.stroke {
                        Some(stroke) => Some(stroke_border(self, c, stroke)?),
                        None => Some(none_border()),
                    };
                    if side == 0 {
                        borders.top = border;
                    } else {
                        borders.bottom = border;
                    }
                }
            }
        }
        for (index, side) in [(x, 0), (x + cols, 1)] {
            if let Some(lines) = grid.vlines.get(index) {
                for line in lines.iter().filter(|l| covers(l, y, rows)) {
                    let border = match &line.stroke {
                        Some(stroke) => Some(stroke_border(self, c, stroke)?),
                        None => Some(none_border()),
                    };
                    if side == 0 {
                        borders.left = border;
                    } else {
                        borders.right = border;
                    }
                }
            }
        }
        Ok(())
    }
}

fn horizontal(a: typst_library::layout::Alignment) -> Option<Align> {
    match a.x()? {
        typst_library::layout::HAlignment::Center => Some(Align::Center),
        typst_library::layout::HAlignment::Right | typst_library::layout::HAlignment::End => {
            Some(Align::Right)
        }
        _ => None,
    }
}

fn cell_span(cell: &typst_library::layout::grid::resolve::Cell) -> (usize, usize) {
    (cell.colspan.get(), cell.rowspan.get())
}

fn none_border() -> Border {
    Border {
        width: 0.25,
        color: nebu_docx::content::Color::new("000000").expect("a colour"),
        style: LineStyle::None,
    }
}

/// A stroke as a border: its width within what Word draws, its colour
/// and the nearest line Word has.
pub(crate) fn stroke_border(
    m: &mut Mapper,
    c: &Content,
    stroke: &Stroke<Abs>,
) -> Result<Border, Error> {
    let width = stroke.thickness.unwrap_or(Abs::pt(1.0)).to_pt();
    let color = match &stroke.paint {
        typst_library::foundations::Smart::Custom(paint) => m.color(c.span(), paint)?,
        typst_library::foundations::Smart::Auto => {
            nebu_docx::content::Color::new("000000").expect("a colour")
        }
    };
    let style = match &stroke.dash {
        typst_library::foundations::Smart::Custom(Some(dash)) => dash_style(m, c, dash),
        _ => LineStyle::Single,
    };
    let clamped = width.clamp(0.25, 6.0);
    if (clamped - width).abs() > 0.001 && width > 0.0 {
        m.warn(
            c.span(),
            format!("a {width} pt line is drawn {clamped} pt wide in Word"),
        );
    }
    if width == 0.0 {
        return Ok(Border {
            width: 0.25,
            color,
            style: LineStyle::None,
        });
    }
    Ok(Border {
        width: clamped,
        color,
        style,
    })
}

fn dash_style(m: &mut Mapper, c: &Content, dash: &DashPattern<Abs>) -> LineStyle {
    // A pattern of short dashes reads as dotted, anything else as dashed.
    let short = dash.array.iter().all(|d| {
        matches!(d, typst_library::visualize::DashLength::LineWidth) || {
            if let typst_library::visualize::DashLength::Length(l) = d {
                l.to_pt() < 1.5
            } else {
                true
            }
        }
    });
    m.warn(
        c.span(),
        "a dash pattern is drawn as the nearest line Word has",
    );
    if short {
        LineStyle::Dotted
    } else {
        LineStyle::Dashed
    }
}

/// Relative column widths, when every column has a fixed or fractional
/// size of one kind.
fn widths(cols: &[Sizing], width: usize) -> Option<Vec<f64>> {
    let cols: Vec<&Sizing> = cols
        .iter()
        .step_by(if cols.len() > width { 2 } else { 1 })
        .collect();
    if cols.len() != width {
        return None;
    }
    if cols.iter().all(|c| matches!(c, Sizing::Fr(_))) {
        let w: Vec<f64> = cols
            .iter()
            .map(|c| match c {
                Sizing::Fr(f) => f.get(),
                _ => 1.0,
            })
            .collect();
        if w.iter().all(|v| (*v - w[0]).abs() < 1e-9) {
            return None;
        }
        return Some(w);
    }
    if cols
        .iter()
        .all(|c| matches!(c, Sizing::Rel(r) if r.rel.is_zero() && r.abs.abs.to_pt() > 0.0 && r.abs.em.is_zero()))
    {
        return Some(
            cols.iter()
                .map(|c| match c {
                    Sizing::Rel(r) => r.abs.abs.to_pt(),
                    _ => 1.0,
                })
                .collect(),
        );
    }
    if cols
        .iter()
        .all(|c| matches!(c, Sizing::Rel(r) if r.abs.is_zero() && r.rel.get() > 0.0))
    {
        return Some(
            cols.iter()
                .map(|c| match c {
                    Sizing::Rel(r) => r.rel.get(),
                    _ => 1.0,
                })
                .collect(),
        );
    }
    None
}

#[allow(dead_code)]
fn _colour(c: &typst_library::visualize::Color) -> nebu_docx::content::Color {
    hex_color(c)
}
