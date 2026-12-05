//! Realised Typst content to the content model.
//!
//! Content is realised in the inline mode, which keeps elements in source
//! order with their style chains and groups list items into lists. The
//! mapping groups inline content into paragraphs itself, at paragraph
//! breaks and around block elements.
//!
//! Marks are read from the style chain as differences from a baseline:
//! the library's defaults, plus the styles an element sets for itself
//! (a heading's size and weight, a raw block's font), so a heading in the
//! Heading 1 style gets no direct bold or size, while
//! `#show heading: set text(fill: blue)` colours its text.

use nebu_docx::content::{
    Align, Block, Color, Image, Inline, LinkTarget, List, ListItem, Marks, Math, TableStyleDef,
};
use typst_library::foundations::{Content, Packed, Resolve, ShowSet, StyleChain, Value};
use typst_library::introspection::{MetadataElem, TagElem};
use typst_library::layout::{
    AlignElem, Alignment, BlockElem, BoxElem, ColbreakElem, HAlignment, HElem, PagebreakElem, VElem,
};
use typst_library::math::EquationElem;
use typst_library::model::{
    BibliographyElem, CiteElem, CiteGroup, Destination, EmphElem, EnumElem, FigureElem,
    FootnoteBody, FootnoteElem, HeadingElem, LinkElem, LinkTarget as TypstLink, ListElem,
    OutlineElem, ParElem, ParbreakElem, QuoteElem, RefElem, StrongElem, TableElem, TermsElem,
};
use typst_library::routines::{Pair, RealizationKind};
use typst_library::text::{
    FontStyle, FontWeight, HighlightElem, LinebreakElem, RawContent, RawElem, SmallcapsElem,
    SmartQuoteElem, SpaceElem, StrikeElem, SubElem, SuperElem, TextElem, UnderlineElem,
};
use typst_library::visualize::{ImageElem, Paint};
use typst_syntax::Span;

use crate::{Cx, Error, Warning};

/// The label of the marker `styled-table` puts before its table.
const STYLE_MARKER: &str = "tabellion-table-style";
/// The label of the marker `keep("...")` puts in block position.
const KEEP_MARKER: &str = "tabellion-keep";
/// The label of the marker `styled("...")[...]` puts before a block.
const BLOCK_STYLE_MARKER: &str = "tabellion-style";
/// The label of the marker `styled("...")[...]` puts after its body.
const BLOCK_STYLE_END_MARKER: &str = "tabellion-style-end";

/// How text is formatted around a point: the marks of enclosing elements
/// (strong, emph, underline …) and the baseline to compare styles with.
#[derive(Clone)]
pub(crate) struct Ctx<'a> {
    pub(crate) marks: Marks,
    pub(crate) base: StyleChain<'a>,
}

/// A table style that `styled-table` announced for the next table, with
/// the styles outside its own set rules.
struct Pending<'a> {
    def: TableStyleDef,
    styles: StyleChain<'a>,
}

pub(crate) struct Mapper<'m, 'a, 'e> {
    pub(crate) cx: &'m mut Cx<'a, 'e>,
    pub(crate) warnings: Vec<Warning>,
    pub(crate) table_styles: Vec<TableStyleDef>,
    pending: Option<Pending<'a>>,
    pending_style: Option<String>,
    /// Elements realised and cells read so far, against
    /// `ContentLimits::max_items`.
    items: usize,
    /// Bytes of text so far, against `ContentLimits::max_bytes`.
    text_bytes: usize,
    /// Current nesting depth, against `ContentLimits::max_depth`.
    depth: usize,
}

impl<'m, 'a, 'e> Mapper<'m, 'a, 'e> {
    pub(crate) fn new(cx: &'m mut Cx<'a, 'e>) -> Self {
        Mapper {
            cx,
            warnings: Vec::new(),
            table_styles: Vec::new(),
            pending: None,
            pending_style: None,
            items: 0,
            text_bytes: 0,
            depth: 0,
        }
    }

    /// The whole document.
    pub(crate) fn document(&mut self, content: &'a Content) -> Result<Vec<Block>, Error> {
        let styles = self.cx.styles;
        let ctx = Ctx {
            marks: Marks::default(),
            base: styles,
        };
        self.flow(content, styles, &ctx)
    }

    /// Realises content in the inline mode.
    pub(crate) fn realize(
        &mut self,
        content: &'a Content,
        styles: StyleChain<'a>,
    ) -> Result<Vec<Pair<'a>>, Error> {
        let cx = &mut *self.cx;
        typst_realize::realize(
            RealizationKind::Par,
            cx.engine,
            &mut cx.locator,
            cx.arenas,
            content,
            styles,
        )
        .map_err(|e| crate::diagnostic_error(cx.world, &e))
        .and_then(|pairs| {
            self.count(content.span(), pairs.len())?;
            Ok(pairs)
        })
    }

    /// Counts `n` more items, and stops at the engine's limit: the content
    /// would be refused when it is written, so the rest is not built.
    pub(crate) fn count(&mut self, span: Span, n: usize) -> Result<(), Error> {
        self.items = self.items.saturating_add(n);
        let max = self.cx.world.limits().content.max_items;
        if self.items > max {
            return Err(Error::Limit {
                place: self.cx.place(span),
                message: format!(
                    "the source makes more than {max} blocks, inlines, rows and cells \
                     (ContentLimits::max_items)"
                ),
            });
        }
        Ok(())
    }

    /// Counts bytes of text against the engine's limit.
    pub(crate) fn count_text(&mut self, span: Span, n: usize) -> Result<(), Error> {
        self.text_bytes = self.text_bytes.saturating_add(n);
        let max = self.cx.world.limits().content.max_bytes;
        if self.text_bytes > max {
            return Err(Error::Limit {
                place: self.cx.place(span),
                message: format!(
                    "the source makes more than {max} bytes of text (ContentLimits::max_bytes)"
                ),
            });
        }
        Ok(())
    }

    /// Runs `f` one nesting level deeper, stopping at `ContentLimits::max_depth`.
    pub(crate) fn descend<T>(
        &mut self,
        span: Span,
        f: impl FnOnce(&mut Self) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let max = self.cx.world.limits().content.max_depth;
        if self.depth >= max {
            return Err(Error::Limit {
                place: self.cx.place(span),
                message: format!(
                    "the source nests deeper than {max} levels (ContentLimits::max_depth)"
                ),
            });
        }
        self.depth += 1;
        let result = f(self);
        self.depth -= 1;
        result
    }

    pub(crate) fn unsupported(&self, span: Span, what: impl Into<String>) -> Error {
        Error::Unsupported {
            place: self.cx.place(span),
            what: what.into(),
        }
    }

    pub(crate) fn warn(&mut self, span: Span, message: impl Into<String>) {
        self.warnings.push(Warning {
            place: self.cx.place(span),
            message: message.into(),
        });
    }

    /// A baseline with the styles an element sets for itself.
    fn with_show_set(&self, content: &Content, base: StyleChain<'a>) -> StyleChain<'a> {
        match content.with::<dyn ShowSet>() {
            Some(e) => {
                let own = self.cx.arenas.styles.alloc(e.show_set(base));
                let parent: &'a StyleChain<'a> = self.cx.arenas.bump.alloc(base);
                parent.chain(own)
            }
            None => base,
        }
    }

    /// Content in block position: paragraphs and blocks.
    pub(crate) fn flow(
        &mut self,
        content: &'a Content,
        styles: StyleChain<'a>,
        ctx: &Ctx<'a>,
    ) -> Result<Vec<Block>, Error> {
        self.descend(content.span(), |this| {
            let saved_pending_style = this.pending_style.take();
            let result = (|| {
                let pairs = this.realize(content, styles)?;
                let mut blocks = Vec::new();
                let mut para = Para::default();
                for (c, s) in pairs {
                    if let Some(tag) = c.to_packed::<TagElem>() {
                        if let Some(keep_id) = this.keep_marker(tag)? {
                            para.flush(&mut blocks);
                            this.pending_style = None;
                            blocks.push(Block::Keep { id: keep_id });
                            continue;
                        }
                        if let Some(style_name) = this.style_marker(tag)? {
                            para.flush(&mut blocks);
                            this.pending_style = Some(style_name);
                            continue;
                        }
                        if this.style_end_marker(tag) {
                            para.flush(&mut blocks);
                            this.pending_style = None;
                            continue;
                        }
                        if this.marker(tag, s)? {
                            para.flush(&mut blocks);
                        }
                        continue;
                    }
                    if c.is::<ParbreakElem>() {
                        para.flush(&mut blocks);
                        continue;
                    }
                    if this.block(c, s, ctx, &mut para, &mut blocks)? {
                        continue;
                    }
                    if para.inlines.is_empty() && para.align.is_none() {
                        para.align = this.align_of(s, ctx.base);
                    }
                    this.inline(c, s, ctx, &mut para.inlines)?;
                    if !para.inlines.is_empty() && para.style.is_none() {
                        para.style = this.pending_style.take();
                    }
                }
                para.flush(&mut blocks);
                Ok(blocks)
            })();
            this.pending_style = saved_pending_style;
            result
        })
    }

    /// The alignment a style chain gives, where it differs from the
    /// baseline's.
    fn align_of(&self, s: StyleChain<'a>, base: StyleChain<'a>) -> Option<Align> {
        let here = s.get(AlignElem::alignment);
        if here == base.get(AlignElem::alignment) {
            return None;
        }
        horizontal(here)
    }

    /// A block element: true if `c` was one.
    fn block(
        &mut self,
        c: &'a Content,
        s: StyleChain<'a>,
        ctx: &Ctx<'a>,
        para: &mut Para,
        blocks: &mut Vec<Block>,
    ) -> Result<bool, Error> {
        if let Some(h) = c.to_packed::<HeadingElem>() {
            para.flush(blocks);
            self.pending_style = None;
            let level = h.resolve_level(s).get();
            if level > 9 {
                return Err(self.unsupported(c.span(), "a heading below level 9"));
            }
            let base = self.with_show_set(c, ctx.base);
            let inner = Ctx {
                marks: ctx.marks.clone(),
                base,
            };
            let content = self.inlines(&h.body, s, &inner, "a heading")?;
            blocks.push(Block::Heading {
                level: level as u8,
                content,
                label: self.label(c)?,
            });
            return Ok(true);
        }
        if let Some(list) = c.to_packed::<ListElem>() {
            para.flush(blocks);
            self.pending_style = None;
            let list = self.bullet_list(list, s, ctx)?;
            blocks.push(Block::List(list));
            return Ok(true);
        }
        if let Some(list) = c.to_packed::<EnumElem>() {
            para.flush(blocks);
            self.pending_style = None;
            let list = self.number_list(c, list, s, ctx)?;
            blocks.push(Block::List(list));
            return Ok(true);
        }
        if let Some(terms) = c.to_packed::<TermsElem>() {
            para.flush(blocks);
            for item in &terms.children {
                let mut bold = ctx.clone();
                bold.marks.bold = true;
                let mut content = self.inlines(&item.term, s, &bold, "a term")?;
                self.count_text(c.span(), 1)?;
                push_text(&mut content, " ", ctx.marks.clone());
                content.extend(self.inlines(&item.description, s, ctx, "a term")?);
                blocks.push(paragraph(content, None));
            }
            return Ok(true);
        }
        if let Some(quote) = c.to_packed::<QuoteElem>()
            && quote.block.get(s)
        {
            para.flush(blocks);
            self.warn(
                c.span(),
                "a block quote is written in the body style, in italics",
            );
            let mut italic = ctx.clone();
            italic.marks.italic = true;
            blocks.extend(self.flow(&quote.body, s, &italic)?);
            if let Some(attribution) = quote.attribution.get_ref(s) {
                let who = match attribution {
                    typst_library::model::Attribution::Content(c) => c,
                    typst_library::model::Attribution::Label(_) => {
                        return Err(self.unsupported(c.span(), "a quote attributed to a label"));
                    }
                };
                const ATTR_PREFIX: &str = "\u{2014} ";
                self.count_text(c.span(), ATTR_PREFIX.len())?;
                let mut content = vec![Inline::text(ATTR_PREFIX)];
                content.extend(self.inlines(
                    self.cx.arenas.content.alloc(who.clone()),
                    s,
                    ctx,
                    "a quote",
                )?);
                blocks.push(paragraph(content, Some(Align::Right)));
            }
            return Ok(true);
        }
        if let Some(raw) = c.to_packed::<RawElem>()
            && raw.block.get(s)
        {
            para.flush(blocks);
            let text = raw_text(raw);
            self.count_text(c.span(), text.len())?;
            let mut marks = ctx.marks.clone();
            marks.code = true;
            blocks.push(paragraph(vec![Inline::Text { text, marks }], None));
            return Ok(true);
        }
        if let Some(table) = c.to_packed::<TableElem>() {
            para.flush(blocks);
            let pending = self.pending.take();
            let pending_style = self.pending_style.take();
            let mut t = self.table(
                c,
                table,
                s,
                ctx,
                pending.as_ref().map(|p| (&p.def, p.styles)),
            )?;
            if t.style.is_none() {
                t.style = pending_style;
            }
            blocks.push(Block::Table(t));
            return Ok(true);
        }
        if let Some(figure) = c.to_packed::<FigureElem>() {
            para.flush(blocks);
            let pending_style = self.pending_style.take();
            let mut fig = self.figure(c, figure, s, ctx)?;
            if let Block::Table(ref mut t) = fig
                && t.style.is_none()
            {
                t.style = pending_style;
            }
            blocks.push(fig);
            return Ok(true);
        }
        if let Some(eq) = c.to_packed::<EquationElem>()
            && eq.block.get(s)
        {
            para.flush(blocks);
            self.pending_style = None;
            blocks.push(Block::Equation {
                math: self.math(eq, s)?,
                label: self.label(c)?,
            });
            return Ok(true);
        }
        if c.is::<PagebreakElem>() {
            para.flush(blocks);
            self.pending_style = None;
            blocks.push(Block::PageBreak);
            return Ok(true);
        }
        if c.is::<ColbreakElem>() {
            return Err(self.unsupported(c.span(), "a column break"));
        }
        if let Some(par) = c.to_packed::<ParElem>() {
            para.flush(blocks);
            blocks.extend(self.flow(&par.body, s, ctx)?);
            return Ok(true);
        }
        if let Some(block) = c.to_packed::<BlockElem>() {
            para.flush(blocks);
            if block.fill.get_ref(s).is_some()
                || has_stroke(&block.stroke.get_cloned(s))
                || !block.width.get(s).is_auto()
                || !matches!(block.height.get(s), typst_library::layout::Sizing::Auto)
            {
                return Err(
                    self.unsupported(c.span(), "a block with a fill, a border or a fixed size")
                );
            }
            match &block.body.get_ref(s) {
                None => {}
                Some(typst_library::layout::BlockBody::Content(body)) => {
                    blocks.extend(self.flow(self.cx.arenas.content.alloc(body.clone()), s, ctx)?);
                }
                Some(_) => {
                    return Err(self.unsupported(c.span(), "a block laid out by a function"));
                }
            }
            return Ok(true);
        }
        if c.is::<VElem>() {
            para.flush(blocks);
            self.warn(c.span(), "vertical spacing is left to Word's styles");
            return Ok(true);
        }
        if c.is::<MetadataElem>() {
            // Metadata has no text; `styled-table`'s marker comes in a tag.
            return Ok(true);
        }
        if c.is::<OutlineElem>() {
            para.flush(blocks);
            self.warn(
                c.span(),
                "an outline is left out; insert a table of contents in Word, which fills it",
            );
            return Ok(true);
        }
        if c.is::<BibliographyElem>() {
            para.flush(blocks);
            self.warn(
                c.span(),
                "a bibliography is left out; the citation tool writes the reference list",
            );
            return Ok(true);
        }
        Ok(false)
    }

    /// Reads a `#keep("...")` marker tag, returning the validated block id.
    fn keep_marker(&mut self, tag: &Packed<TagElem>) -> Result<Option<String>, Error> {
        let typst_library::introspection::Tag::Start(elem, _) = &tag.tag else {
            return Ok(None);
        };
        let Some(meta) = elem.to_packed::<MetadataElem>() else {
            return Ok(None);
        };
        if elem.label().map(|l| l.resolve().as_str() == KEEP_MARKER) != Some(true) {
            return Ok(None);
        }
        let id = match &meta.value {
            Value::Dict(dict) => match dict.get("tabellion-keep").ok() {
                Some(Value::Str(s)) => s.to_string(),
                _ => {
                    return Err(Error::Typst {
                        place: self.cx.place(elem.span()),
                        message: "keep needs a block id string".into(),
                    });
                }
            },
            _ => {
                return Err(Error::Typst {
                    place: self.cx.place(elem.span()),
                    message: "keep needs a block id string".into(),
                });
            }
        };
        id.parse::<nebu_docx::BlockId>().map_err(|e| Error::Typst {
            place: self.cx.place(elem.span()),
            message: format!("invalid keep block id: {e}"),
        })?;
        Ok(Some(id))
    }

    /// Reads a `#styled("...")[...]` marker tag, returning the style name.
    fn style_marker(&mut self, tag: &Packed<TagElem>) -> Result<Option<String>, Error> {
        let typst_library::introspection::Tag::Start(elem, _) = &tag.tag else {
            return Ok(None);
        };
        let Some(meta) = elem.to_packed::<MetadataElem>() else {
            return Ok(None);
        };
        if elem
            .label()
            .map(|l| l.resolve().as_str() == BLOCK_STYLE_MARKER)
            != Some(true)
        {
            return Ok(None);
        }
        match &meta.value {
            Value::Dict(dict) => match dict.get("tabellion-style").ok() {
                Some(Value::Str(s)) => Ok(Some(s.to_string())),
                _ => Err(Error::Typst {
                    place: self.cx.place(elem.span()),
                    message: "styled needs a style name string".into(),
                }),
            },
            _ => Err(Error::Typst {
                place: self.cx.place(elem.span()),
                message: "styled needs a style name string".into(),
            }),
        }
    }

    /// Returns true if `tag` is the closing marker of `#styled("...")[...]`.
    fn style_end_marker(&self, tag: &Packed<TagElem>) -> bool {
        let typst_library::introspection::Tag::Start(elem, _) = &tag.tag else {
            return false;
        };
        elem.to_packed::<MetadataElem>().is_some()
            && elem
                .label()
                .map(|l| l.resolve().as_str() == BLOCK_STYLE_END_MARKER)
                == Some(true)
    }

    /// Reads the marker `styled-table` puts before its table, which
    /// realisation hands over in the start tag of the metadata. True if
    /// the tag was one.
    fn marker(&mut self, tag: &Packed<TagElem>, s: StyleChain<'a>) -> Result<bool, Error> {
        let typst_library::introspection::Tag::Start(elem, _) = &tag.tag else {
            return Ok(false);
        };
        let Some(meta) = elem.to_packed::<MetadataElem>() else {
            return Ok(false);
        };
        if elem.label().map(|l| l.resolve().as_str() == STYLE_MARKER) != Some(true) {
            return Ok(false);
        }
        let style = match &meta.value {
            Value::Dict(dict) => dict.get("tabellion-table-style").ok(),
            _ => None,
        };
        let Some(style) = style else {
            return Err(self.unsupported(elem.span(), "a table style marker without a style"));
        };
        let def = crate::style::from_value(style, s).map_err(|e| Error::Typst {
            place: self.cx.place(elem.span()),
            message: format!("the table style: {e}"),
        })?;
        self.pending = Some(Pending { def, styles: s });
        Ok(true)
    }

    /// The inlines of content in a line of text.
    pub(crate) fn inlines(
        &mut self,
        content: &'a Content,
        styles: StyleChain<'a>,
        ctx: &Ctx<'a>,
        within: &str,
    ) -> Result<Vec<Inline>, Error> {
        let mut out = Vec::new();
        self.inlines_into(content, styles, ctx, within, &mut out)?;
        trim(&mut out);
        Ok(out)
    }

    fn inlines_into(
        &mut self,
        content: &'a Content,
        styles: StyleChain<'a>,
        ctx: &Ctx<'a>,
        within: &str,
        out: &mut Vec<Inline>,
    ) -> Result<(), Error> {
        self.descend(content.span(), |this| {
            for (c, s) in this.realize(content, styles)? {
                if let Some(tag) = c.to_packed::<TagElem>() {
                    if this.keep_marker(tag)?.is_some() {
                        return Err(this.unsupported(c.span(), format!("`keep` in {within}")));
                    }
                    continue;
                }
                if c.is::<ParbreakElem>() {
                    return Err(
                        this.unsupported(c.span(), format!("a paragraph break in {within}"))
                    );
                }
                if is_block(c, s) {
                    return Err(this.unsupported(c.span(), format!("{} in {within}", describe(c))));
                }
                this.inline(c, s, ctx, out)?;
            }
            Ok(())
        })
    }

    /// One inline element.
    fn inline(
        &mut self,
        c: &'a Content,
        s: StyleChain<'a>,
        ctx: &Ctx<'a>,
        out: &mut Vec<Inline>,
    ) -> Result<(), Error> {
        if let Some(t) = c.to_packed::<TextElem>() {
            self.count_text(c.span(), t.text.len())?;
            let marks = self.marks(s, ctx)?;
            push_text(out, &t.text, marks);
            return Ok(());
        }
        if c.is::<SpaceElem>() {
            push_space(out, self.marks(s, ctx)?);
            return Ok(());
        }
        if c.is::<LinebreakElem>() {
            out.push(Inline::LineBreak);
            return Ok(());
        }
        if let Some(q) = c.to_packed::<SmartQuoteElem>() {
            let double = q.double.get(s);
            let open = match out.last() {
                Some(Inline::Text { text, .. }) => text
                    .chars()
                    .last()
                    .is_none_or(|ch| ch.is_whitespace() || "([{\u{2014}\u{2013}".contains(ch)),
                Some(_) => false,
                None => true,
            };
            let ch = match (double, open) {
                (true, true) => "\u{201C}",
                (true, false) => "\u{201D}",
                (false, true) => "\u{2018}",
                (false, false) => "\u{2019}",
            };
            self.count_text(c.span(), ch.len())?;
            push_text(out, ch, self.marks(s, ctx)?);
            return Ok(());
        }
        let mark = |f: fn(&mut Marks)| {
            let mut inner = ctx.clone();
            f(&mut inner.marks);
            inner
        };
        if let Some(e) = c.to_packed::<StrongElem>() {
            return self.inlines_into(&e.body, s, &mark(|m| m.bold = true), "bold text", out);
        }
        if let Some(e) = c.to_packed::<EmphElem>() {
            return self.inlines_into(&e.body, s, &mark(|m| m.italic = true), "italic text", out);
        }
        if let Some(e) = c.to_packed::<UnderlineElem>() {
            return self.inlines_into(
                &e.body,
                s,
                &mark(|m| m.underline = true),
                "underlined text",
                out,
            );
        }
        if let Some(e) = c.to_packed::<StrikeElem>() {
            return self.inlines_into(&e.body, s, &mark(|m| m.strike = true), "struck text", out);
        }
        if let Some(e) = c.to_packed::<SubElem>() {
            return self.inlines_into(
                &e.body,
                s,
                &mark(|m| m.subscript = true),
                "a subscript",
                out,
            );
        }
        if let Some(e) = c.to_packed::<SuperElem>() {
            return self.inlines_into(
                &e.body,
                s,
                &mark(|m| m.superscript = true),
                "a superscript",
                out,
            );
        }
        if let Some(e) = c.to_packed::<SmallcapsElem>() {
            return self.inlines_into(
                &e.body,
                s,
                &mark(|m| m.small_caps = true),
                "small capitals",
                out,
            );
        }
        if let Some(e) = c.to_packed::<HighlightElem>() {
            let fill = match e.fill.get_ref(s) {
                Some(paint) => self.color(c.span(), paint)?,
                None => Color::new("FFFF00").expect("a colour"),
            };
            let mut inner = ctx.clone();
            inner.marks.highlight = Some(fill);
            return self.inlines_into(&e.body, s, &inner, "highlighted text", out);
        }
        if let Some(raw) = c.to_packed::<RawElem>() {
            let text = raw_text(raw);
            self.count_text(c.span(), text.len())?;
            let mut marks = self.marks(s, ctx)?;
            marks.code = true;
            push_text(out, &text, marks);
            return Ok(());
        }
        if let Some(link) = c.to_packed::<LinkElem>() {
            let target = match &link.dest {
                TypstLink::Dest(Destination::Url(url)) => LinkTarget::Url(url.as_str().to_string()),
                TypstLink::Label(label) => {
                    LinkTarget::Label(self.label_name(c.span(), label.resolve().as_str())?)
                }
                TypstLink::Dest(_) => {
                    self.warn(c.span(), "a link to a place on a page is kept as text");
                    return self.inlines_into(&link.body, s, ctx, "a link", out);
                }
            };
            let mut content = Vec::new();
            self.inlines_into(&link.body, s, ctx, "a link", &mut content)?;
            out.push(Inline::Link { target, content });
            return Ok(());
        }
        if let Some(r) = c.to_packed::<RefElem>() {
            if !matches!(
                r.supplement.get_ref(s),
                typst_library::foundations::Smart::Auto
            ) {
                self.warn(
                    c.span(),
                    "a reference's own supplement is left out; Word shows the caption label",
                );
            }
            if matches!(r.form.get(s), typst_library::model::RefForm::Page) {
                return Err(self.unsupported(c.span(), "a page reference"));
            }
            let label = self.label_name(c.span(), r.target.resolve().as_str())?;
            out.push(Inline::Reference { label });
            return Ok(());
        }
        if let Some(cite) = c.to_packed::<CiteElem>() {
            self.warn(
                c.span(),
                "a citation is written as a [@key] marker for the citation tool",
            );
            let text = format!("[@{}]", cite.key.resolve().as_str());
            self.count_text(c.span(), text.len())?;
            push_text(out, &text, self.marks(s, ctx)?);
            return Ok(());
        }
        if let Some(group) = c.to_packed::<CiteGroup>() {
            self.warn(
                c.span(),
                "a citation is written as a [@key] marker for the citation tool",
            );
            let keys: Vec<String> = group
                .children
                .iter()
                .filter_map(|c| c.to_packed::<CiteElem>())
                .map(|c| format!("@{}", c.key.resolve().as_str()))
                .collect();
            let text = format!("[{}]", keys.join("; "));
            self.count_text(c.span(), text.len())?;
            push_text(out, &text, self.marks(s, ctx)?);
            return Ok(());
        }
        if let Some(note) = c.to_packed::<FootnoteElem>() {
            let FootnoteBody::Content(body) = &note.body else {
                return Err(self.unsupported(c.span(), "a footnote that repeats another"));
            };
            let base = Ctx {
                marks: Marks::default(),
                base: self.cx.styles,
            };
            let content = self.flow(self.cx.arenas.content.alloc(body.clone()), s, &base)?;
            out.push(Inline::Footnote { content });
            return Ok(());
        }
        if let Some(eq) = c.to_packed::<EquationElem>() {
            out.push(Inline::Math {
                math: self.math(eq, s)?,
            });
            return Ok(());
        }
        if let Some(image) = c.to_packed::<ImageElem>() {
            out.push(Inline::Image {
                image: self.image(c, image, s)?,
            });
            return Ok(());
        }
        if let Some(b) = c.to_packed::<BoxElem>() {
            if b.fill.get_ref(s).is_some()
                || has_stroke(&b.stroke.get_cloned(s))
                || !b.width.get(s).is_auto()
                || !b.height.get(s).is_auto()
            {
                return Err(
                    self.unsupported(c.span(), "a box with a fill, a border or a fixed size")
                );
            }
            if let Some(body) = b.body.get_ref(s) {
                let body = self.cx.arenas.content.alloc(body.clone());
                return self.inlines_into(body, s, ctx, "a box", out);
            }
            return Ok(());
        }
        if c.is::<HElem>() {
            self.warn(c.span(), "horizontal spacing is written as a space");
            push_space(out, self.marks(s, ctx)?);
            return Ok(());
        }
        if let Some(q) = c.to_packed::<QuoteElem>() {
            let marks = self.marks(s, ctx)?;
            self.count_text(c.span(), "\u{201C}".len() + "\u{201D}".len())?;
            push_text(out, "\u{201C}", marks.clone());
            self.inlines_into(&q.body, s, ctx, "a quote", out)?;
            push_text(out, "\u{201D}", marks);
            return Ok(());
        }
        Err(self.unsupported(c.span(), describe(c)))
    }

    /// The marks of text with this style chain.
    fn marks(&self, s: StyleChain<'a>, ctx: &Ctx<'a>) -> Result<Marks, Error> {
        let mut m = ctx.marks.clone();
        let base = ctx.base;
        let weight = s.get(TextElem::weight).to_number();
        if weight != base.get(TextElem::weight).to_number()
            && weight >= FontWeight::BOLD.to_number() - 100
        {
            m.bold = true;
        }
        let style = s.get(TextElem::style);
        if style != base.get(TextElem::style) && style != FontStyle::Normal {
            m.italic = true;
        }
        let fill = s.get_ref(TextElem::fill);
        if fill != base.get_ref(TextElem::fill)
            && let Paint::Solid(c) = fill
        {
            m.color = Some(hex_color(c));
        }
        let size = s.resolve(TextElem::size).to_pt();
        if (size - base.resolve(TextElem::size).to_pt()).abs() > 0.01 {
            m.size = Some((size * 2.0).round() / 2.0);
        }
        Ok(m)
    }

    /// A solid colour.
    pub(crate) fn color(&self, span: Span, paint: &Paint) -> Result<Color, Error> {
        match paint {
            Paint::Solid(c) => Ok(hex_color(c)),
            _ => Err(self.unsupported(span, "a gradient or tiling fill")),
        }
    }

    /// The content-model label of an element's Typst label.
    pub(crate) fn label(&self, c: &Content) -> Result<Option<String>, Error> {
        match c.label() {
            None => Ok(None),
            Some(l) => self.label_name(c.span(), l.resolve().as_str()).map(Some),
        }
    }

    /// A Typst label as a content-model label: characters Word's bookmark
    /// names do not take become `-`.
    pub(crate) fn label_name(&self, span: Span, name: &str) -> Result<String, Error> {
        let mapped: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let ok = mapped.len() <= 35
            && mapped
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic());
        if ok {
            Ok(mapped)
        } else {
            Err(self.unsupported(
                span,
                format!(
                    "the label <{name}>, which is not up to 35 letters, digits, - and _ starting with a letter,"
                ),
            ))
        }
    }

    fn bullet_list(
        &mut self,
        list: &'a Packed<ListElem>,
        s: StyleChain<'a>,
        ctx: &Ctx<'a>,
    ) -> Result<List, Error> {
        let mut items = Vec::new();
        for item in &list.children {
            items.push(self.item(&item.body, s, ctx)?);
        }
        Ok(List {
            ordered: false,
            items,
        })
    }

    fn number_list(
        &mut self,
        c: &Content,
        list: &'a Packed<EnumElem>,
        s: StyleChain<'a>,
        ctx: &Ctx<'a>,
    ) -> Result<List, Error> {
        if let typst_library::foundations::Smart::Custom(start) = list.start.get(s)
            && start != 1
        {
            return Err(
                self.unsupported(c.span(), format!("a numbered list that starts at {start}"))
            );
        }
        if list.reversed.get(s) {
            return Err(self.unsupported(c.span(), "a reversed numbered list"));
        }
        let mut items = Vec::new();
        for (i, item) in list.children.iter().enumerate() {
            if let typst_library::foundations::Smart::Custom(n) = item.number.get(s)
                && n != i as u64 + 1
            {
                return Err(self.unsupported(item.span(), format!("list number {n} out of order")));
            }
            items.push(self.item(&item.body, s, ctx)?);
        }
        Ok(List {
            ordered: true,
            items,
        })
    }

    /// A list item: its text and any nested lists after it.
    fn item(
        &mut self,
        body: &'a Content,
        s: StyleChain<'a>,
        ctx: &Ctx<'a>,
    ) -> Result<ListItem, Error> {
        self.descend(body.span(), |this| {
            let mut content = Vec::new();
            let mut list: Option<Box<List>> = None;
            let mut extra_lists: Vec<List> = Vec::new();
            for (c, s) in this.realize(body, s)? {
                if c.is::<TagElem>() {
                    continue;
                }
                let nested = if let Some(l) = c.to_packed::<ListElem>() {
                    Some(this.bullet_list(l, s, ctx)?)
                } else if let Some(l) = c.to_packed::<EnumElem>() {
                    Some(this.number_list(c, l, s, ctx)?)
                } else {
                    None
                };
                if let Some(nested) = nested {
                    if list.is_some() {
                        extra_lists.push(nested);
                    } else {
                        list = Some(Box::new(nested));
                    }
                    continue;
                }
                if c.is::<ParbreakElem>() {
                    return Err(this.unsupported(c.span(), "a list item with two paragraphs"));
                }
                if is_block(c, s) {
                    return Err(
                        this.unsupported(c.span(), format!("{} in a list item", describe(c)))
                    );
                }
                if list.is_some() && !c.is::<SpaceElem>() {
                    return Err(this.unsupported(c.span(), "text after a nested list"));
                }
                this.inline(c, s, ctx, &mut content)?;
            }
            trim(&mut content);
            Ok(ListItem {
                content,
                list,
                extra_lists,
            })
        })
    }

    /// A figure: a table with its caption above it, a picture with its
    /// caption below it, or a numbered equation.
    fn figure(
        &mut self,
        c: &'a Content,
        figure: &'a Packed<FigureElem>,
        s: StyleChain<'a>,
        ctx: &Ctx<'a>,
    ) -> Result<Block, Error> {
        let label = self.label(c)?;
        let caption = match figure.caption.get_ref(s) {
            Some(caption) => {
                let body = self.cx.arenas.content.alloc(caption.body.clone());
                Some(self.inlines(body, s, ctx, "a caption")?)
            }
            None => None,
        };
        let inner = self.with_show_set(c, ctx.base);
        let inner = Ctx {
            marks: ctx.marks.clone(),
            base: inner,
        };
        let mut main = None;
        for (c, s) in self.realize(&figure.body, s)? {
            if let Some(tag) = c.to_packed::<TagElem>() {
                self.marker(tag, s)?;
                continue;
            }
            if c.is::<SpaceElem>() || c.is::<ParbreakElem>() || c.is::<MetadataElem>() {
                continue;
            }
            if main.is_some() {
                return Err(self.unsupported(c.span(), "a figure of more than one element"));
            }
            main = Some((c, s));
        }
        let Some((body, bs)) = main else {
            return Err(self.unsupported(c.span(), "an empty figure"));
        };
        if let Some(table) = body.to_packed::<TableElem>() {
            let pending = self.pending.take();
            let mut t = self.table(
                body,
                table,
                bs,
                &inner,
                pending.as_ref().map(|p| (&p.def, p.styles)),
            )?;
            if label.is_some() && caption.is_none() {
                return Err(
                    self.unsupported(c.span(), "a label on a table figure without a caption")
                );
            }
            t.caption = caption;
            t.label = label;
            return Ok(Block::Table(t));
        }
        if let Some(image) = body.to_packed::<ImageElem>() {
            let image = self.image(body, image, bs)?;
            return match caption {
                Some(caption) => Ok(Block::Figure {
                    image,
                    caption,
                    label,
                }),
                None if label.is_some() => {
                    Err(self.unsupported(c.span(), "a label on a picture without a caption"))
                }
                None => Ok(Block::Image { image }),
            };
        }
        if let Some(eq) = body.to_packed::<EquationElem>() {
            if caption.is_some() {
                return Err(self.unsupported(c.span(), "a caption on an equation"));
            }
            return Ok(Block::Equation {
                math: self.math(eq, bs)?,
                label,
            });
        }
        Err(self.unsupported(body.span(), format!("a figure of {}", describe(body))))
    }

    /// A picture: its bytes, and its size where Typst gives it in points.
    fn image(
        &mut self,
        c: &Content,
        elem: &Packed<ImageElem>,
        s: StyleChain<'a>,
    ) -> Result<Image, Error> {
        let data = elem.source.derived.data.as_slice().to_vec();
        if data.starts_with(b"%PDF") {
            return Err(self.unsupported(c.span(), "a PDF picture"));
        }
        let mut image = Image::new(data);
        if let typst_library::foundations::Smart::Custom(width) = elem.width.get(s) {
            if width.rel.is_zero() {
                image.width = Some(width.abs.resolve(s).to_pt());
            } else {
                self.warn(
                    c.span(),
                    "a relative picture width is left out; the picture is sized to fit",
                );
            }
        }
        if let typst_library::layout::Sizing::Rel(height) = elem.height.get(s) {
            if height.rel.is_zero() {
                image.height = Some(height.abs.resolve(s).to_pt());
            } else {
                self.warn(c.span(), "a relative picture height is left out");
            }
        }
        let alt = elem.alt.get_cloned(s).map(|a| a.to_string());
        if let Some(alt) = &alt {
            self.count_text(c.span(), alt.len())?;
        }
        image.alt = alt;
        Ok(image)
    }

    fn math(&mut self, eq: &'a Packed<EquationElem>, s: StyleChain<'a>) -> Result<Math, Error> {
        crate::math::equation(self, eq, s)
    }
}

/// The paragraph being gathered.
#[derive(Default)]
struct Para {
    inlines: Vec<Inline>,
    align: Option<Align>,
    style: Option<String>,
}

impl Para {
    fn flush(&mut self, blocks: &mut Vec<Block>) {
        trim(&mut self.inlines);
        let align = self.align.take();
        let style = self.style.take();
        if self.inlines.is_empty() {
            return;
        }
        let inlines = std::mem::take(&mut self.inlines);
        if let [Inline::Image { image }] = inlines.as_slice() {
            blocks.push(Block::Image {
                image: image.clone(),
            });
            return;
        }
        blocks.push(Block::Paragraph {
            style,
            align,
            content: inlines,
        });
    }
}

fn has_stroke<T>(sides: &typst_library::layout::Sides<Option<Option<T>>>) -> bool {
    [&sides.left, &sides.top, &sides.right, &sides.bottom]
        .iter()
        .any(|side| matches!(side, Some(Some(_))))
}

fn paragraph(content: Vec<Inline>, align: Option<Align>) -> Block {
    Block::Paragraph {
        style: None,
        align,
        content,
    }
}

/// Whether an element stands in block position.
fn is_block(c: &Content, s: StyleChain) -> bool {
    c.is::<HeadingElem>()
        || c.is::<ListElem>()
        || c.is::<EnumElem>()
        || c.is::<TermsElem>()
        || c.is::<TableElem>()
        || c.is::<FigureElem>()
        || c.is::<PagebreakElem>()
        || c.is::<ColbreakElem>()
        || c.is::<ParElem>()
        || c.is::<BlockElem>()
        || c.is::<VElem>()
        || c.is::<OutlineElem>()
        || c.is::<BibliographyElem>()
        || c.to_packed::<EquationElem>()
            .is_some_and(|e| e.block.get(s))
        || c.to_packed::<RawElem>().is_some_and(|e| e.block.get(s))
        || c.to_packed::<QuoteElem>().is_some_and(|e| e.block.get(s))
}

/// A short name for an element in messages.
pub(crate) fn describe(c: &Content) -> String {
    if c.is::<HeadingElem>() {
        return "a heading".into();
    }
    if c.is::<ListElem>() || c.is::<EnumElem>() {
        return "a list".into();
    }
    if c.is::<TableElem>() {
        return "a table".into();
    }
    if c.is::<FigureElem>() {
        return "a figure".into();
    }
    if c.is::<PagebreakElem>() {
        return "a page break".into();
    }
    if c.is::<EquationElem>() {
        return "a display equation".into();
    }
    format!("`{}`", c.func().name())
}

fn horizontal(a: Alignment) -> Option<Align> {
    match a.x()? {
        HAlignment::Center => Some(Align::Center),
        HAlignment::Right | HAlignment::End => Some(Align::Right),
        HAlignment::Left | HAlignment::Start => Some(Align::Left),
    }
}

pub(crate) fn hex_color(c: &typst_library::visualize::Color) -> Color {
    let [r, g, b, _] = c.to_vec4_u8();
    Color::new(&format!("{r:02X}{g:02X}{b:02X}")).expect("six hexadecimal digits")
}

fn raw_text(raw: &RawElem) -> String {
    match &raw.text {
        RawContent::Text(t) => t.to_string(),
        RawContent::Lines(lines) => lines
            .iter()
            .map(|(l, _)| l.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// Text, joined with a run of the same marks before it.
pub(crate) fn push_text(out: &mut Vec<Inline>, text: &str, marks: Marks) {
    if text.is_empty() {
        return;
    }
    if let Some(Inline::Text {
        text: tail,
        marks: m,
    }) = out.last_mut()
        && *m == marks
    {
        tail.push_str(text);
        return;
    }
    out.push(Inline::Text {
        text: text.to_string(),
        marks,
    });
}

/// A space between words, never two and never at the start.
fn push_space(out: &mut Vec<Inline>, marks: Marks) {
    match out.last() {
        None => {}
        Some(Inline::Text { text, .. }) if text.ends_with(' ') || text.ends_with('\n') => {}
        _ => push_text(out, " ", marks),
    }
}

/// Drops spaces at the start and the end.
fn trim(out: &mut Vec<Inline>) {
    while let Some(Inline::Text { text, .. }) = out.last_mut() {
        let t = text.trim_end_matches(' ').to_string();
        if t.is_empty() {
            out.pop();
        } else {
            *text = t;
            break;
        }
    }
    while let Some(Inline::Text { text, .. }) = out.first_mut() {
        let t = text.trim_start_matches(' ').to_string();
        if t.is_empty() {
            out.remove(0);
        } else {
            *text = t;
            break;
        }
    }
}
