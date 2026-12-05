use nebu_docx::content::{Align, Block, Inline, LinkTarget, NumberAlign};

use super::*;

fn blocks(source: &str) -> Vec<Block> {
    convert(&Input::text(source)).unwrap().content.blocks
}

fn error(source: &str) -> Error {
    convert(&Input::text(source)).unwrap_err()
}

fn text_of(inlines: &[Inline]) -> String {
    inlines
        .iter()
        .map(|i| match i {
            Inline::Text { text, .. } => text.clone(),
            Inline::Reference { label } => format!("@{label}"),
            Inline::Link { content, .. } => text_of(content),
            Inline::Footnote { .. } => "[note]".into(),
            Inline::Math { .. } => "$".into(),
            Inline::LineBreak => "\n".into(),
            _ => "?".into(),
        })
        .collect()
}

fn para(b: &Block) -> &[Inline] {
    match b {
        Block::Paragraph { content, .. } => content,
        other => panic!("a paragraph: {other:?}"),
    }
}

#[test]
fn reads_headings_paragraphs_and_marks() {
    let got = blocks("= Survey <survey>\n\nA *bold* and _italic_ `code` line.\n\nSecond.");
    assert_eq!(got.len(), 3, "{got:#?}");
    let Block::Heading {
        level,
        content,
        label,
    } = &got[0]
    else {
        panic!("{got:?}")
    };
    assert_eq!(*level, 1);
    assert_eq!(label.as_deref(), Some("survey"));
    // The heading's own size and weight are left to the Heading 1 style.
    assert!(
        matches!(&content[..], [Inline::Text { text, marks }] if text == "Survey" && marks.is_empty()),
        "{content:?}"
    );
    let line = para(&got[1]);
    assert_eq!(text_of(line), "A bold and italic code line.");
    let marked: Vec<(String, bool, bool, bool)> = line
        .iter()
        .filter_map(|i| match i {
            Inline::Text { text, marks } => {
                Some((text.clone(), marks.bold, marks.italic, marks.code))
            }
            _ => None,
        })
        .collect();
    assert!(
        marked.contains(&("bold".into(), true, false, false)),
        "{marked:?}"
    );
    assert!(
        marked.contains(&("italic".into(), false, true, false)),
        "{marked:?}"
    );
    assert!(
        marked.contains(&("code".into(), false, false, true)),
        "{marked:?}"
    );
    assert_eq!(text_of(para(&got[2])), "Second.");
}

#[test]
fn applies_show_rules_set_rules_and_code() {
    let got = blocks(
        "#show \"Ltd\": [Limited]\n#show heading: set text(fill: rgb(\"#385723\"))\n#let sites = (\"North\", \"East\")\n= Counts\n\nWrens Ltd counted #sites.len() sites: #sites.join(\", \").\n\n#set text(fill: blue)\nBlue.",
    );
    let Block::Heading { content, .. } = &got[0] else {
        panic!("{got:?}")
    };
    let Inline::Text { marks, .. } = &content[0] else {
        panic!("{content:?}")
    };
    assert_eq!(marks.color.as_ref().map(|c| c.hex()), Some("385723"));
    assert!(!marks.bold, "{marks:?}");
    assert_eq!(
        text_of(para(&got[1])),
        "Wrens Limited counted 2 sites: North, East."
    );
    let Inline::Text { marks, .. } = &para(&got[2])[0] else {
        panic!()
    };
    assert_eq!(marks.color.as_ref().map(|c| c.hex()), Some("0074D9"));
}

#[test]
fn reads_lists() {
    let got = blocks("- one\n  - nested\n- two\n\n+ first\n+ second\n");
    assert_eq!(got.len(), 2, "{got:#?}");
    let Block::List(bullets) = &got[0] else {
        panic!()
    };
    assert!(!bullets.ordered);
    assert_eq!(bullets.items.len(), 2);
    assert_eq!(text_of(&bullets.items[0].content), "one");
    assert_eq!(
        text_of(&bullets.items[0].list.as_ref().unwrap().items[0].content),
        "nested"
    );
    let Block::List(numbers) = &got[1] else {
        panic!()
    };
    assert!(numbers.ordered);
    let err = error("1. one\n3. three\n");
    assert!(
        matches!(&err, Error::Unsupported { what, place } if what == "list number 3 out of order" && place.line == 2),
        "{err}"
    );
}

#[test]
fn reads_figures_tables_references_and_notes() {
    let got = blocks(
        "#figure(table(columns: 3, table.header[Site][Visits][Pairs], table.cell(colspan: 2)[North], [41.5], [East], [9], [33.0]), caption: [Breeding pairs]) <tab:sites>\n\nSee @tab:sites.#footnote[Counted at dawn.] More at #link(\"https://example.org\")[the survey].",
    );
    let Block::Table(t) = &got[0] else {
        panic!("{got:?}")
    };
    assert_eq!(t.label.as_deref(), Some("tab-sites"));
    assert_eq!(text_of(t.caption.as_ref().unwrap()), "Breeding pairs");
    assert_eq!(t.header_rows, 1);
    assert_eq!(t.rows.len(), 3);
    assert_eq!(t.rows[1].cells.len(), 2);
    assert_eq!(t.rows[1].cells[0].column_span, 2);
    let line = para(&got[1]);
    assert_eq!(text_of(line), "See @tab-sites.[note] More at the survey.");
    assert!(line.iter().any(|i| matches!(i, Inline::Link { target: LinkTarget::Url(u), .. } if u == "https://example.org")));
    let note = line
        .iter()
        .find_map(|i| match i {
            Inline::Footnote { content } => Some(content),
            _ => None,
        })
        .unwrap();
    assert_eq!(text_of(para(&note[0])), "Counted at dawn.");
}

#[test]
fn reads_table_strokes_fills_and_alignment() {
    let got = blocks(
        "#table(columns: 2, fill: (x, y) => if y == 0 { rgb(\"#e2efda\") }, align: (left, right), stroke: 0.5pt + rgb(\"#385723\"), [Site], [Pairs], [North], [41.5], table.hline(stroke: 2pt))",
    );
    let Block::Table(t) = &got[0] else { panic!() };
    let head = &t.rows[0].cells[0];
    assert_eq!(head.shading.as_ref().map(|c| c.hex()), Some("E2EFDA"));
    let pairs = &t.rows[1].cells[1];
    assert_eq!(pairs.align, Some(Align::Right));
    let borders = pairs.borders.as_ref().unwrap();
    assert_eq!(borders.top.as_ref().unwrap().width, 0.5);
    assert_eq!(borders.bottom.as_ref().unwrap().width, 2.0);
}

#[test]
fn reads_math() {
    let got = blocks("Inline $x^2 + 1$ here.\n\n$ sum_(i=1)^n frac(a, b) $ <eq-sum>\n");
    let line = para(&got[0]);
    let Some(Inline::Math { math }) = line.iter().find(|i| matches!(i, Inline::Math { .. })) else {
        panic!("{line:?}")
    };
    assert!(math.omml.contains("<m:sSup>"), "{}", math.omml);
    let Block::Equation { math, label } = &got[1] else {
        panic!("{got:?}")
    };
    assert_eq!(label.as_deref(), Some("eq-sum"));
    assert!(math.omml.contains("<m:nary>"), "{}", math.omml);
    assert!(math.omml.contains("<m:f>"), "{}", math.omml);
    for (src, part) in [
        ("$sqrt(x) + root(3, y)$", "<m:rad>"),
        ("$mat(1, 2; 3, 4)$", "<m:m>"),
        ("$vec(a, b)$", "<m:m>"),
        ("$cases(1 \"if\" x, 0)$", "<m:m>"),
        ("$hat(x)$", "<m:acc>"),
        ("$lr((a + b))$", "<m:d>"),
        ("$sin x$", "<m:nor/>"),
        ("$x'$", "\u{2032}"),
    ] {
        let got = blocks(src);
        let Some(Inline::Math { math }) = para(&got[0]).first() else {
            panic!("{src}")
        };
        assert!(math.omml.contains(part), "{src}: {}", math.omml);
        // Every equation parses as XML.
        nebu_docx::content::Content {
            blocks: got.clone(),
            table_styles: vec![],
        }
        .check(&nebu_docx::ContentLimits::default())
        .unwrap_or_else(|e| panic!("{src}: {e}"));
    }
}

#[test]
fn names_what_has_no_word_form() {
    for (source, what, line, column) in [
        ("Text\n\n#grid(columns: 2, [a], [b])\n", "`grid`", 3, 2),
        ("#place(top)[Moved]\n", "`place`", 1, 2),
        ("#rect(width: 2cm)\n", "`rect`", 1, 2),
        (
            "A #box(fill: red)[boxed] word.\n",
            "a box with a fill, a border or a fixed size",
            1,
            4,
        ),
        (
            "Some #strong[bold\n\n text].\n",
            "a paragraph break in bold text",
            1,
            18,
        ),
    ] {
        match error(source) {
            Error::Unsupported { place, what: w } => {
                assert_eq!(w, what, "{source:?}");
                assert_eq!((place.line, place.column), (line, column), "{source:?}");
            }
            other => panic!("{source:?}: {other}"),
        }
    }
    let err = error("#image(\"wren.png\")\n");
    assert!(err.to_string().contains("reads no files"), "{err}");
    let err = error("#let x = \n");
    assert!(
        matches!(err, Error::Typst { ref place, .. } if place.line == 1),
        "{err}"
    );
}

#[test]
fn leaves_spacing_to_word_with_a_warning() {
    let done = convert(&Input::text("One.\n\n#v(2em)\n\nTwo.")).unwrap();
    assert_eq!(done.content.blocks.len(), 2);
    assert_eq!(done.warnings.len(), 1);
    assert_eq!(done.warnings[0].place.line, 3);
}

const STYLES: &str = r##"#import "@local/tabellion:0.1.0": table-style, styled-table
#let compact = table-style(
  name: "Compact Data", font-size: 9pt,
  header: (fill: rgb("#7f6000"), color: white, bold: true),
  band-fill: rgb("#fff2cc"),
  top: 1.5pt + rgb("#7f6000"), bottom: 1.5pt + rgb("#7f6000"),
  numbers: "decimal",
)
#let plain = (name: "Plain Grid", inside-h: 0.5pt)
"##;

#[test]
fn reads_table_styles_bound_in_source() {
    let def = table_style(&Input::text(STYLES), "compact").unwrap();
    assert_eq!(def.name, "Compact Data");
    assert_eq!(def.size, Some(9.0));
    let header = def.header.as_ref().unwrap();
    assert_eq!(header.fill.as_ref().unwrap().hex(), "7F6000");
    assert_eq!(header.color.as_ref().unwrap().hex(), "FFFFFF");
    assert!(header.bold);
    assert_eq!(def.band_fill.as_ref().unwrap().hex(), "FFF2CC");
    assert_eq!(def.borders.top.as_ref().unwrap().width, 1.5);
    assert_eq!(def.numbers, Some(NumberAlign::Decimal));
    let plain = table_style(&Input::text(STYLES), "plain").unwrap();
    assert_eq!(plain.borders.inside_h.as_ref().unwrap().width, 0.5);
    let err = table_style(&Input::text(STYLES), "wide").unwrap_err();
    assert!(err.to_string().contains("compact, plain"), "{err}");
    let err = table_style(&Input::text("#let x = (name: \"X\", colour: red)"), "x").unwrap_err();
    assert!(err.to_string().contains("no key \"colour\""), "{err}");
}

#[test]
fn styled_tables_take_their_style() {
    let source = format!(
        "{STYLES}\n#figure(styled-table(compact, columns: 2, table.header[Site][Pairs], [North], [41.5]), caption: [Pairs]) <tab-pairs>\n"
    );
    let done = convert(&Input::text(source)).unwrap();
    let Block::Table(t) = &done.content.blocks[0] else {
        panic!("{:?}", done.content.blocks)
    };
    assert_eq!(t.style.as_deref(), Some("Compact Data"));
    assert_eq!(t.label.as_deref(), Some("tab-pairs"));
    // The look styled-table draws for Typst is left to the style.
    assert!(
        t.rows
            .iter()
            .flat_map(|r| &r.cells)
            .all(|c| c.shading.is_none() && c.borders.is_none())
    );
    let Inline::Text { marks, .. } = &para(&t.rows[0].cells[0].content[0])[0] else {
        panic!()
    };
    assert!(marks.is_empty(), "{marks:?}");
    assert_eq!(done.content.table_styles.len(), 1);
    assert_eq!(
        done.content.table_styles[0],
        table_style(&Input::text(STYLES), "compact").unwrap()
    );
}

#[test]
fn files_read_next_to_the_source() {
    let dir = tempfile::tempdir().unwrap();
    let png = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../samples/wren.png"
    ))
    .unwrap();
    std::fs::write(dir.path().join("wren.png"), png).unwrap();
    std::fs::write(dir.path().join("styles.typ"), STYLES).unwrap();
    std::fs::write(
        dir.path().join("report.typ"),
        "#import \"styles.typ\": compact\n#figure(image(\"wren.png\", width: 4cm, alt: \"A wren\"), caption: [A wren]) <fig-wren>\n",
    )
    .unwrap();
    let done = convert(&Input::file(dir.path().join("report.typ")).unwrap()).unwrap();
    let Block::Figure { image, label, .. } = &done.content.blocks[0] else {
        panic!("{:?}", done.content.blocks)
    };
    assert_eq!(label.as_deref(), Some("fig-wren"));
    assert_eq!(image.alt.as_deref(), Some("A wren"));
    assert!((image.width.unwrap() - 113.385).abs() < 0.01);
    let err = convert(&Input::file(dir.path().join("report.typ")).unwrap()).map(|_| ());
    assert!(err.is_ok());
    let err = convert(&Input::text_in("#include \"../x.typ\"", dir.path())).unwrap_err();
    assert!(matches!(err, Error::Typst { .. }), "{err}");
    let err = Input::file(dir.path().join("missing.typ")).unwrap_err();
    assert!(matches!(err, Error::Io { .. }));
    // An error in a file names it.
    std::fs::write(dir.path().join("bad.typ"), "Fine.\n\n#grid()\n").unwrap();
    let err = convert(&Input::file(dir.path().join("bad.typ")).unwrap()).unwrap_err();
    assert_eq!(err.to_string(), "bad.typ:3:2: `grid` has no Word form");
}

#[test]
fn r2_p2_9_styled_marker_never_leaks_past_heading_or_empty_body() {
    let got_heading = blocks(
        r#"#styled("Title", kind: "title")[= Title]

Plain"#,
    );
    assert_eq!(got_heading.len(), 2, "{got_heading:#?}");
    assert!(matches!(&got_heading[0], Block::Heading { level: 1, .. }));
    assert!(matches!(
        &got_heading[1],
        Block::Paragraph { style: None, .. }
    ));

    let got_empty = blocks(
        r#"#styled("Title")[]

Plain"#,
    );
    assert_eq!(got_empty.len(), 1, "{got_empty:#?}");
    assert!(matches!(
        &got_empty[0],
        Block::Paragraph { style: None, .. }
    ));

    let got_normal = blocks(
        r#"#styled("Title", kind: "title")[Report Title]

Plain"#,
    );
    assert_eq!(got_normal.len(), 2, "{got_normal:#?}");
    assert!(matches!(
        &got_normal[0],
        Block::Paragraph {
            style: Some(s),
            ..
        } if s == "Title"
    ));
    assert!(matches!(
        &got_normal[1],
        Block::Paragraph { style: None, .. }
    ));
}

#[test]
fn r2_p2_8_typst_nested_list_type_change_preserves_hierarchy() {
    let got = blocks("- A\n  - B\n  + C\n- D\n");
    assert_eq!(got.len(), 1, "{got:#?}");
    let Block::List(outer) = &got[0] else {
        panic!("expected single list: {got:#?}");
    };
    assert!(!outer.ordered);
    assert_eq!(outer.items.len(), 2);
    assert_eq!(text_of(&outer.items[0].content), "A");
    assert_eq!(text_of(&outer.items[1].content), "D");
    let sub0 = outer.items[0].list.as_ref().expect("bullet B");
    assert!(!sub0.ordered);
    assert_eq!(text_of(&sub0.items[0].content), "B");
    assert_eq!(outer.items[0].extra_lists.len(), 1);
    assert!(outer.items[0].extra_lists[0].ordered);
    assert_eq!(
        text_of(&outer.items[0].extra_lists[0].items[0].content),
        "C"
    );
}
