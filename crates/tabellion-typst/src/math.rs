//! Typst math as Office Math.
//!
//! An equation's body is realised in math mode, which resolves symbols
//! and applies show rules, and each element maps to its Office Math
//! object: fractions to `m:f`, scripts to `m:sSub`, `m:sSup` and
//! `m:sSubSup`, roots to `m:rad`, delimiters to `m:d`, accents to
//! `m:acc`, big operators with limits to `m:nary`, matrices, vectors and
//! cases to `m:m` in `m:d`, operators such as `sin` to upright runs.

use nebu_docx::content::Math;
use typst_library::foundations::SymbolElem;
use typst_library::foundations::{Content, Packed, StyleChain};
use typst_library::introspection::TagElem;
use typst_library::layout::HElem;
use typst_library::math::{
    AccentElem, AttachElem, BinomElem, CasesElem, ClassElem, EquationElem, FracElem, LimitsElem,
    LrElem, MatElem, MidElem, OpElem, OverbraceElem, OverbracketElem, OverlineElem, PrimesElem,
    RootElem, ScriptsElem, StretchElem, UnderbraceElem, UnderbracketElem, UnderlineElem, VecElem,
};
use typst_library::routines::RealizationKind;
use typst_library::text::{LinebreakElem, SpaceElem, TextElem};
use typst_syntax::Span;

use crate::Error;
use crate::map::Mapper;

/// The n-ary operators that take display limits.
const NARY: [&str; 12] = ["∑", "∏", "∐", "⋀", "⋁", "⋂", "⋃", "∫", "∬", "∭", "∮", "⨁"];

pub(crate) fn equation<'a>(
    m: &mut Mapper<'_, 'a, '_>,
    eq: &'a Packed<EquationElem>,
    s: StyleChain<'a>,
) -> Result<Math, Error> {
    let display = eq.block.get(s);
    let inner = body(m, &eq.body, s, display)?;
    Ok(Math::omml(&format!("<m:oMath>{inner}</m:oMath>")))
}

/// Realises math content and counts its elements against `ContentLimits::max_items`.
fn realize_math<'a>(
    m: &mut Mapper<'_, 'a, '_>,
    content: &'a Content,
    s: StyleChain<'a>,
) -> Result<Vec<typst_library::routines::Pair<'a>>, Error> {
    let cx = &mut *m.cx;
    let pairs = typst_realize::realize(
        RealizationKind::Math,
        cx.engine,
        &mut cx.locator,
        cx.arenas,
        content,
        s,
    )
    .map_err(|e| crate::diagnostic_error(cx.world, &e))?;
    m.count(content.span(), pairs.len())?;
    Ok(pairs)
}

/// Math content as Office Math, without the outer element.
fn body<'a>(
    m: &mut Mapper<'_, 'a, '_>,
    content: &'a Content,
    s: StyleChain<'a>,
    display: bool,
) -> Result<String, Error> {
    m.descend(content.span(), |m| {
        let pairs = realize_math(m, content, s)?;
        let mut out = String::new();
        let mut i = 0;
        while i < pairs.len() {
            let (c, s) = pairs[i];
            i += 1;
            if c.is::<TagElem>() || c.is::<SpaceElem>() || c.is::<HElem>() {
                continue;
            }
            out.push_str(&element(m, c, s, display)?);
        }
        Ok(out)
    })
}

/// The text of plain math content, for operators and delimiters.
fn plain(c: &Content) -> Option<String> {
    if let Some(t) = c.to_packed::<SymbolElem>() {
        return Some(t.text.to_string());
    }
    if let Some(t) = c.to_packed::<TextElem>() {
        return Some(t.text.to_string());
    }
    None
}

fn element<'a>(
    m: &mut Mapper<'_, 'a, '_>,
    c: &'a Content,
    s: StyleChain<'a>,
    display: bool,
) -> Result<String, Error> {
    if let Some(t) = c.to_packed::<SymbolElem>() {
        m.count_text(c.span(), t.text.len())?;
        return Ok(run(&t.text, face(s, false)));
    }
    if let Some(t) = c.to_packed::<TextElem>() {
        // Text in quotes and numbers set upright; a lone letter keeps
        // the math italics.
        let upright = t.text.chars().count() > 1
            && !t.text.chars().all(|ch| ch.is_ascii_digit() || ch == '.');
        let text = t.text.as_str().replace('-', "\u{2212}");
        m.count_text(c.span(), text.len())?;
        return Ok(run(&text, face(s, upright)));
    }
    if let Some(a) = c.to_packed::<AttachElem>() {
        return attach(m, a, s, display);
    }
    if let Some(f) = c.to_packed::<FracElem>() {
        let num = body(m, &f.num, s, false)?;
        let den = body(m, &f.denom, s, false)?;
        return Ok(format!(
            "<m:f><m:num>{num}</m:num><m:den>{den}</m:den></m:f>"
        ));
    }
    if let Some(b) = c.to_packed::<BinomElem>() {
        if b.lower.len() != 1 {
            return Err(m.unsupported(c.span(), "a multinomial"));
        }
        let up = body(m, &b.upper, s, false)?;
        let low = body(m, &b.lower[0], s, false)?;
        return Ok(format!(
            "<m:d><m:e><m:f><m:fPr><m:type m:val=\"noBar\"/></m:fPr><m:num>{up}</m:num><m:den>{low}</m:den></m:f></m:e></m:d>"
        ));
    }
    if let Some(r) = c.to_packed::<RootElem>() {
        let radicand = body(m, &r.radicand, s, display)?;
        return Ok(match r.index.get_ref(s) {
            None => format!(
                "<m:rad><m:radPr><m:degHide m:val=\"1\"/></m:radPr><m:deg/><m:e>{radicand}</m:e></m:rad>"
            ),
            Some(index) => {
                let index = m.cx.arenas.content.alloc(index.clone());
                let index = body(m, index, s, false)?;
                format!("<m:rad><m:deg>{index}</m:deg><m:e>{radicand}</m:e></m:rad>")
            }
        });
    }
    if let Some(lr) = c.to_packed::<LrElem>() {
        return delimited(m, c, &lr.body, s, display);
    }
    if c.is::<MidElem>() {
        let mid = c.to_packed::<MidElem>().expect("a mid element");
        return body(m, &mid.body, s, display);
    }
    if let Some(a) = c.to_packed::<AccentElem>() {
        let base = body(m, &a.base, s, display)?;
        m.count_text(c.span(), a.accent.0.len_utf8())?;
        let chr = escape(&a.accent.0.to_string());
        return Ok(format!(
            "<m:acc><m:accPr><m:chr m:val=\"{chr}\"/></m:accPr><m:e>{base}</m:e></m:acc>"
        ));
    }
    if let Some(op) = c.to_packed::<OpElem>() {
        let text = plain_text(&op.text)
            .ok_or_else(|| m.unsupported(c.span(), "an operator that is not text"))?;
        m.count_text(c.span(), text.len())?;
        return Ok(run(
            &text,
            Face {
                upright: true,
                bold: false,
            },
        ));
    }
    if let Some(mat) = c.to_packed::<MatElem>() {
        if mat.augment.get_cloned(s).is_some() {
            return Err(m.unsupported(c.span(), "an augmented matrix"));
        }
        let mut rows = Vec::new();
        for row in &mat.rows {
            let mut cells = Vec::new();
            for cell in row {
                cells.push(body(m, cell, s, false)?);
            }
            rows.push(cells);
        }
        let delim = mat.delim.get(s);
        return in_delims(m, c.span(), &matrix(&rows), delim.open(), delim.close());
    }
    if let Some(v) = c.to_packed::<VecElem>() {
        let mut rows = Vec::new();
        for cell in &v.children {
            rows.push(vec![body(m, cell, s, false)?]);
        }
        let delim = v.delim.get(s);
        return in_delims(m, c.span(), &matrix(&rows), delim.open(), delim.close());
    }
    if let Some(cases) = c.to_packed::<CasesElem>() {
        if cases.reverse.get(s) {
            return Err(m.unsupported(c.span(), "cases with the brace on the right"));
        }
        let mut rows = Vec::new();
        for cell in &cases.children {
            rows.push(vec![body(m, cell, s, false)?]);
        }
        let delim = cases.delim.get(s);
        return in_delims(m, c.span(), &matrix(&rows), delim.open(), None);
    }
    if let Some(p) = c.to_packed::<PrimesElem>() {
        let text = primes(p.count);
        m.count_text(c.span(), text.len())?;
        return Ok(run(&text, face(s, false)));
    }
    if let Some(l) = c.to_packed::<LimitsElem>() {
        return body(m, &l.body, s, display);
    }
    if let Some(l) = c.to_packed::<ScriptsElem>() {
        return body(m, &l.body, s, false);
    }
    if let Some(l) = c.to_packed::<StretchElem>() {
        return body(m, &l.body, s, display);
    }
    if let Some(l) = c.to_packed::<ClassElem>() {
        return body(m, &l.body, s, display);
    }
    if let Some(e) = c.to_packed::<EquationElem>() {
        return body(m, &e.body, s, display);
    }
    if let Some(u) = c.to_packed::<UnderlineElem>() {
        let b = body(m, &u.body, s, display)?;
        return Ok(format!(
            "<m:bar><m:barPr><m:pos m:val=\"bot\"/></m:barPr><m:e>{b}</m:e></m:bar>"
        ));
    }
    if let Some(u) = c.to_packed::<OverlineElem>() {
        let b = body(m, &u.body, s, display)?;
        return Ok(format!(
            "<m:bar><m:barPr><m:pos m:val=\"top\"/></m:barPr><m:e>{b}</m:e></m:bar>"
        ));
    }
    if let Some(u) = c.to_packed::<UnderbraceElem>() {
        return group_chr(
            m,
            &u.body,
            u.annotation.get_ref(s).as_ref(),
            s,
            "\u{23DF}",
            "bot",
        );
    }
    if let Some(u) = c.to_packed::<OverbraceElem>() {
        return group_chr(
            m,
            &u.body,
            u.annotation.get_ref(s).as_ref(),
            s,
            "\u{23DE}",
            "top",
        );
    }
    if let Some(u) = c.to_packed::<UnderbracketElem>() {
        return group_chr(
            m,
            &u.body,
            u.annotation.get_ref(s).as_ref(),
            s,
            "\u{23B5}",
            "bot",
        );
    }
    if let Some(u) = c.to_packed::<OverbracketElem>() {
        return group_chr(
            m,
            &u.body,
            u.annotation.get_ref(s).as_ref(),
            s,
            "\u{23B4}",
            "top",
        );
    }
    if c.is::<LinebreakElem>() {
        return Err(m.unsupported(c.span(), "a line break in an equation"));
    }
    Err(m.unsupported(c.span(), format!("`{}` in math", c.func().name())))
}

/// Scripts, and big operators with limits.
fn attach<'a>(
    m: &mut Mapper<'_, 'a, '_>,
    a: &'a Packed<AttachElem>,
    s: StyleChain<'a>,
    display: bool,
) -> Result<String, Error> {
    let opt =
        |m: &mut Mapper<'_, 'a, '_>, c: Option<&'a Content>| -> Result<Option<String>, Error> {
            match c {
                Some(c) => body(m, c, s, false).map(Some),
                None => Ok(None),
            }
        };
    let t =
        a.t.get_ref(s)
            .as_ref()
            .map(|c| &*m.cx.arenas.content.alloc(c.clone()));
    let b =
        a.b.get_ref(s)
            .as_ref()
            .map(|c| &*m.cx.arenas.content.alloc(c.clone()));
    let tr =
        a.tr.get_ref(s)
            .as_ref()
            .map(|c| &*m.cx.arenas.content.alloc(c.clone()));
    let br =
        a.br.get_ref(s)
            .as_ref()
            .map(|c| &*m.cx.arenas.content.alloc(c.clone()));
    if a.tl.get_ref(s).is_some() || a.bl.get_ref(s).is_some() {
        m.warn(a.span(), "a script on the left is placed on the right");
    }
    let tl =
        a.tl.get_ref(s)
            .as_ref()
            .map(|c| &*m.cx.arenas.content.alloc(c.clone()));
    let bl =
        a.bl.get_ref(s)
            .as_ref()
            .map(|c| &*m.cx.arenas.content.alloc(c.clone()));
    let sup = join(
        opt(m, t.or(tr).or(tl))?,
        opt(m, if t.is_some() { tr } else { None })?,
    );
    let sub = join(
        opt(m, b.or(br).or(bl))?,
        opt(m, if b.is_some() { br } else { None })?,
    );
    // A big operator takes its limits as `m:nary`, with the operand as
    // the next sibling.
    let base_text = big_operator(&a.base);
    if let Some(op) = base_text
        && (display || t.is_some() || b.is_some())
    {
        m.count_text(a.span(), op.len())?;
        return Ok(nary(
            &op,
            sub.as_deref(),
            sup.as_deref(),
            display || t.is_some() || b.is_some(),
        ));
    }
    let base = body(m, &a.base, s, display)?;
    Ok(match (sub, sup) {
        (Some(sub), Some(sup)) => format!(
            "<m:sSubSup><m:e>{base}</m:e><m:sub>{sub}</m:sub><m:sup>{sup}</m:sup></m:sSubSup>"
        ),
        (Some(sub), None) => format!("<m:sSub><m:e>{base}</m:e><m:sub>{sub}</m:sub></m:sSub>"),
        (None, Some(sup)) => format!("<m:sSup><m:e>{base}</m:e><m:sup>{sup}</m:sup></m:sSup>"),
        (None, None) => base,
    })
}

fn join(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(a), Some(b)) => Some(format!("{a}{b}")),
        (a, None) => a,
        (None, b) => b,
    }
}

/// The operator of a base that takes limits, looking through `limits`.
fn big_operator(c: &Content) -> Option<String> {
    let c = match c.to_packed::<LimitsElem>() {
        Some(l) => &l.body,
        None => c,
    };
    let text = plain(c)?;
    NARY.contains(&text.as_str()).then_some(text)
}

fn nary(op: &str, sub: Option<&str>, sup: Option<&str>, limits: bool) -> String {
    let loc = if limits
        && !op.starts_with('∫')
        && !op.starts_with('∬')
        && !op.starts_with('∭')
        && !op.starts_with('∮')
    {
        "undOvr"
    } else {
        "subSup"
    };
    let mut pr = format!("<m:naryPr><m:chr m:val=\"{op}\"/><m:limLoc m:val=\"{loc}\"/>");
    if sub.is_none() {
        pr.push_str("<m:subHide m:val=\"1\"/>");
    }
    if sup.is_none() {
        pr.push_str("<m:supHide m:val=\"1\"/>");
    }
    pr.push_str("</m:naryPr>");
    let sub = sub.map_or("<m:sub/>".to_string(), |s| format!("<m:sub>{s}</m:sub>"));
    let sup = sup.map_or("<m:sup/>".to_string(), |s| format!("<m:sup>{s}</m:sup>"));
    format!("<m:nary>{pr}{sub}{sup}<m:e/></m:nary>")
}

/// `lr`: the first and last elements of the body are the delimiters.
fn delimited<'a>(
    m: &mut Mapper<'_, 'a, '_>,
    c: &Content,
    content: &'a Content,
    s: StyleChain<'a>,
    display: bool,
) -> Result<String, Error> {
    m.descend(c.span(), |m| {
        let pairs: Vec<_> = realize_math(m, content, s)?
            .into_iter()
            .filter(|(c, _)| !c.is::<TagElem>() && !c.is::<SpaceElem>())
            .collect();
        // `lr((a))` holds the group `(a)`, itself an `lr`.
        if let [(inner, s)] = pairs.as_slice()
            && let Some(lr) = inner.to_packed::<LrElem>()
        {
            return delimited(m, c, &lr.body, *s, display);
        }
        let delim = |c: &Content| {
            plain(c).or_else(|| c.to_packed::<StretchElem>().and_then(|s| plain(&s.body)))
        };
        let (Some(first), Some(last)) = (pairs.first(), pairs.last()) else {
            return Err(m.unsupported(c.span(), "an empty `lr`"));
        };
        let (Some(open), Some(close)) = (delim(first.0), delim(last.0)) else {
            return Err(m.unsupported(c.span(), "`lr` without delimiters"));
        };
        m.count_text(c.span(), open.len() + close.len())?;
        let mut inner = String::new();
        if pairs.len() > 2 {
            for (c, s) in &pairs[1..pairs.len() - 1] {
                inner.push_str(&element(m, c, *s, display)?);
            }
        }
        Ok(format!(
            "<m:d><m:dPr><m:begChr m:val=\"{}\"/><m:endChr m:val=\"{}\"/></m:dPr><m:e>{inner}</m:e></m:d>",
            attr(&open),
            attr(&close)
        ))
    })
}

fn group_chr<'a>(
    m: &mut Mapper<'_, 'a, '_>,
    content: &'a Content,
    annotation: Option<&Content>,
    s: StyleChain<'a>,
    chr: &str,
    pos: &str,
) -> Result<String, Error> {
    let b = body(m, content, s, false)?;
    let group = format!(
        "<m:groupChr><m:groupChrPr><m:chr m:val=\"{chr}\"/><m:pos m:val=\"{pos}\"/></m:groupChrPr><m:e>{b}</m:e></m:groupChr>"
    );
    let Some(annotation) = annotation else {
        return Ok(group);
    };
    let annotation = m.cx.arenas.content.alloc(annotation.clone());
    let a = body(m, annotation, s, false)?;
    Ok(if pos == "bot" {
        format!("<m:limLow><m:e>{group}</m:e><m:lim>{a}</m:lim></m:limLow>")
    } else {
        format!("<m:limUpp><m:e>{group}</m:e><m:lim>{a}</m:lim></m:limUpp>")
    })
}

fn matrix(rows: &[Vec<String>]) -> String {
    let mut out = String::from("<m:m>");
    for row in rows {
        out.push_str("<m:mr>");
        for cell in row {
            out.push_str(&format!("<m:e>{cell}</m:e>"));
        }
        out.push_str("</m:mr>");
    }
    out.push_str("</m:m>");
    out
}

fn in_delims(
    m: &mut Mapper<'_, '_, '_>,
    span: Span,
    inner: &str,
    open: Option<char>,
    close: Option<char>,
) -> Result<String, Error> {
    let bytes = open.map_or(0, char::len_utf8) + close.map_or(0, char::len_utf8);
    if bytes > 0 {
        m.count_text(span, bytes)?;
    }
    let open = open.map(|c| attr(&c.to_string())).unwrap_or_default();
    let close = close.map(|c| attr(&c.to_string())).unwrap_or_default();
    Ok(format!(
        "<m:d><m:dPr><m:begChr m:val=\"{open}\"/><m:endChr m:val=\"{close}\"/></m:dPr><m:e>{inner}</m:e></m:d>"
    ))
}

fn primes(n: usize) -> String {
    match n {
        1 => "\u{2032}".into(),
        2 => "\u{2033}".into(),
        3 => "\u{2034}".into(),
        n => "\u{2032}".repeat(n),
    }
}

fn plain_text(c: &Content) -> Option<String> {
    if let Some(t) = plain(c) {
        return Some(t);
    }
    let seq = c.to_packed::<typst_library::foundations::SequenceElem>()?;
    let mut out = String::new();
    for child in &seq.children {
        out.push_str(&plain(child)?);
    }
    Some(out)
}

/// How a math run is set.
#[derive(Clone, Copy, Default)]
struct Face {
    upright: bool,
    bold: bool,
}

/// The face the style chain gives: `upright` and `bold` set it.
fn face(s: StyleChain, upright: bool) -> Face {
    let italic = s.get(EquationElem::italic);
    Face {
        upright: upright || italic == Some(false),
        bold: s.get(EquationElem::bold),
    }
}

/// A run of math text as Word writes it: bold italics are `bi`, upright
/// text is `nor`, with Word's bold beside it for bold upright text.
fn run(text: &str, face: Face) -> String {
    let props = match (face.bold, face.upright) {
        (true, false) => "<m:rPr><m:sty m:val=\"bi\"/></m:rPr>",
        (_, true) => "<m:rPr><m:nor/></m:rPr>",
        (false, false) => "",
    };
    let wprops = if face.bold && face.upright {
        "<w:rPr><w:b/></w:rPr>"
    } else {
        ""
    };
    format!(
        "<m:r>{props}{wprops}<m:t xml:space=\"preserve\">{}</m:t></m:r>",
        escape(text)
    )
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

fn attr(text: &str) -> String {
    escape(text).replace('"', "&quot;")
}
