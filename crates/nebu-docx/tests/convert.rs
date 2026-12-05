//! Comprehensive tests for bidirectional `convert`:
//! - Word -> JSON / Typst / Markdown
//! - Markdown -> Word (with ContentLimits & ECMA-376 XSD validation)
//! - Word -> JSON -> Word round-trip (with XSD validation)
//! - `#keep` byte-for-byte preservation of content controls & text boxes (with XSD validation)

mod support;

use std::path::Path;

use nebu_docx::content::{
    Align, Block, Cell, Color, Content, ContentLimits, Image, Inline, LinkTarget, List, ListItem,
    Marks, Math, Row, Source, Table,
};
use nebu_docx::convert::{
    ExtractOptions, ImageExtract, extract_content, from_markdown, to_markdown, to_typst,
    write_to_document,
};
use nebu_docx::{Document, Place, Revisions, Track, WriteOptions, ns};

fn template() -> Document {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/report-template.docx");
    Document::open(&path).expect("open report-template.docx")
}

fn wren_png() -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/wren.png");
    std::fs::read(path).expect("read wren.png")
}

fn assert_xsd_valid(doc: &mut Document, label: &str) {
    let bytes = doc.to_bytes().expect("serialize docx");
    let errs = support::xsd::validate_docx(&bytes);
    assert!(
        errs.is_empty(),
        "{label}: ECMA-376 XSD validation failed:\n{}",
        errs.join("\n")
    );
}

#[test]
fn word_to_json_typst_markdown_rich_document() {
    let mut doc = template();
    let content = Content {
        blocks: vec![
            Block::Heading {
                level: 1,
                content: vec![Inline::text("Survey Results")],
                label: Some("sec-results".into()),
            },
            Block::Paragraph {
                style: None,
                align: None,
                content: vec![
                    Inline::text("Plain "),
                    Inline::Text {
                        text: "bold".into(),
                        marks: Marks {
                            bold: true,
                            ..Marks::default()
                        },
                    },
                    Inline::text(", "),
                    Inline::Text {
                        text: "italic".into(),
                        marks: Marks {
                            italic: true,
                            ..Marks::default()
                        },
                    },
                    Inline::text(", "),
                    Inline::Text {
                        text: "code()".into(),
                        marks: Marks {
                            code: true,
                            ..Marks::default()
                        },
                    },
                    Inline::text(", "),
                    Inline::Text {
                        text: "strike".into(),
                        marks: Marks {
                            strike: true,
                            ..Marks::default()
                        },
                    },
                    Inline::text(", x"),
                    Inline::Text {
                        text: "2".into(),
                        marks: Marks {
                            superscript: true,
                            ..Marks::default()
                        },
                    },
                    Inline::text(", H"),
                    Inline::Text {
                        text: "2".into(),
                        marks: Marks {
                            subscript: true,
                            ..Marks::default()
                        },
                    },
                    Inline::text("O, "),
                    Inline::Link {
                        target: LinkTarget::Url("https://example.org".into()),
                        content: vec![Inline::text("Example")],
                    },
                    Inline::text(", see "),
                    Inline::Reference {
                        label: "tab-counts".into(),
                    },
                    Inline::Footnote {
                        content: vec![Block::Paragraph {
                            style: None,
                            align: None,
                            content: vec![Inline::text("Recorded in June.")],
                        }],
                    },
                    Inline::text("."),
                ],
            },
            Block::List(List {
                ordered: false,
                items: vec![
                    ListItem {
                        content: vec![Inline::text("North site")],
                        list: Some(Box::new(List {
                            ordered: true,
                            items: vec![
                                ListItem {
                                    content: vec![Inline::text("Reedbed")],
                                    list: None,
                                },
                                ListItem {
                                    content: vec![Inline::text("Willow")],
                                    list: None,
                                },
                            ],
                        })),
                    },
                    ListItem {
                        content: vec![Inline::text("South site")],
                        list: None,
                    },
                ],
            }),
            Block::Table(Table {
                rows: vec![
                    Row {
                        cells: vec![
                            Cell {
                                content: vec![Block::Paragraph {
                                    style: None,
                                    align: Some(Align::Left),
                                    content: vec![Inline::text("Site")],
                                }],
                                row_span: 1,
                                column_span: 1,
                                align: Some(Align::Left),
                                vertical_align: None,
                                shading: None,
                                borders: None,
                            },
                            Cell {
                                content: vec![Block::Paragraph {
                                    style: None,
                                    align: Some(Align::Right),
                                    content: vec![Inline::text("Counts")],
                                }],
                                row_span: 1,
                                column_span: 2,
                                align: Some(Align::Right),
                                vertical_align: None,
                                shading: Some(Color::new("E2EFDA").unwrap()),
                                borders: None,
                            },
                        ],
                    },
                    Row {
                        cells: vec![
                            Cell::new(vec![Block::Paragraph {
                                style: None,
                                align: None,
                                content: vec![Inline::text("North")],
                            }]),
                            Cell::new(vec![Block::Paragraph {
                                style: None,
                                align: None,
                                content: vec![Inline::text("12")],
                            }]),
                            Cell::new(vec![Block::Paragraph {
                                style: None,
                                align: None,
                                content: vec![Inline::text("41.5")],
                            }]),
                        ],
                    },
                ],
                header_rows: 1,
                first_column: false,
                style: None,
                widths: None,
                caption: Some(vec![Inline::text("Breeding pairs by site")]),
                label: Some("tab-counts".into()),
            }),
            Block::Figure {
                image: Image {
                    source: Source::Data(wren_png()),
                    fallback: None,
                    width: Some(120.0),
                    height: None,
                    alt: Some("A wren".into()),
                    title: None,
                },
                caption: vec![Inline::text("Wren at north site")],
                label: Some("fig-wren".into()),
            },
            Block::Equation {
                math: Math::omml("<m:oMath><m:r><m:t>E=mc</m:t></m:r></m:oMath>"),
                label: Some("eq-energy".into()),
            },
        ],
        table_styles: Vec::new(),
    };

    write_to_document(&mut doc, None, &content, &WriteOptions::default()).unwrap();
    assert_xsd_valid(&mut doc, "rich source doc");

    let dir = tempfile::tempdir().unwrap();
    let media_dir = dir.path().join("report_media");
    let extracted = extract_content(
        &mut doc,
        &ExtractOptions {
            revisions: Revisions::Accepted,
            pack: None,
            extract_images: Some(ImageExtract {
                dir: media_dir.clone(),
                rel_prefix: "report_media".into(),
            }),
        },
    )
    .unwrap();

    // JSON round-trip check
    let json = extracted.to_json();
    let parsed = Content::from_json(json.as_bytes()).expect("extracted JSON parses cleanly");
    assert!(!parsed.blocks.is_empty());

    // Verify extracted image exists cleanly in report_media/
    assert!(media_dir.exists(), "image dir should be created");
    let files: Vec<_> = std::fs::read_dir(&media_dir).unwrap().collect();
    assert_eq!(files.len(), 1);

    // Typst emission checks
    let typ = to_typst(&extracted, None);
    assert!(
        typ.contains("= Survey Results <sec-results>"),
        "typ:\n{typ}"
    );
    assert!(typ.contains("#strong[bold]"), "typ:\n{typ}");
    assert!(typ.contains("#emph[italic]"), "typ:\n{typ}");
    assert!(typ.contains("`code()`"), "typ:\n{typ}");
    assert!(typ.contains("#strike[strike]"), "typ:\n{typ}");
    assert!(typ.contains("#super[2]"), "typ:\n{typ}");
    assert!(typ.contains("#sub[2]"), "typ:\n{typ}");
    assert!(
        typ.contains("#link(\"https://example.org\")[Example]"),
        "typ:\n{typ}"
    );
    assert!(typ.contains("@tab-counts"), "typ:\n{typ}");
    assert!(typ.contains("#footnote[Recorded in June.]"), "typ:\n{typ}");
    assert!(typ.contains("- North site"), "typ:\n{typ}");
    assert!(typ.contains("  + Reedbed"), "typ:\n{typ}");
    assert!(typ.contains("colspan: 2"), "typ:\n{typ}");
    assert!(typ.contains("table.header("), "typ:\n{typ}");
    assert!(typ.contains("<tab-counts>"), "typ:\n{typ}");
    assert!(typ.contains("#figure("), "typ:\n{typ}");
    assert!(typ.contains("<fig-wren>"), "typ:\n{typ}");
    assert!(typ.contains("$ E=mc $ <eq-energy>"), "typ:\n{typ}");

    // Markdown emission checks
    let md = to_markdown(&extracted);
    assert!(md.contains("# Survey Results {#sec-results}"), "md:\n{md}");
    assert!(md.contains("**bold**"), "md:\n{md}");
    assert!(md.contains("*italic*"), "md:\n{md}");
    assert!(md.contains("`code()`"), "md:\n{md}");
    assert!(md.contains("~~strike~~"), "md:\n{md}");
    assert!(md.contains("^2^"), "md:\n{md}");
    assert!(md.contains("~2~"), "md:\n{md}");
    assert!(md.contains("[Example](https://example.org)"), "md:\n{md}");
    assert!(md.contains("@tab-counts"), "md:\n{md}");
    assert!(md.contains("[^1]"), "md:\n{md}");
    assert!(md.contains("[^1]: Recorded in June."), "md:\n{md}");
    assert!(md.contains("- North site"), "md:\n{md}");
    assert!(md.contains("  1. Reedbed"), "md:\n{md}");
    assert!(md.contains("| Site | Counts |  |"), "md:\n{md}");
    assert!(
        md.contains(": Breeding pairs by site {#tab-counts}"),
        "md:\n{md}"
    );
    assert!(
        md.contains("![Wren at north site](report_media/"),
        "md:\n{md}"
    );
    assert!(md.contains("{#fig-wren}"), "md:\n{md}");

    // Round-trip JSON -> Word with XSD validation
    let mut out_doc = template();
    let opts = WriteOptions::for_content(&parsed, Some(dir.path().to_path_buf()));
    write_to_document(&mut out_doc, None, &parsed, &opts).unwrap();
    assert_xsd_valid(&mut out_doc, "json roundtrip docx");
}

#[test]
fn word_revisions_views_accepted_rejected_current() {
    let mut doc = template();
    // Write base paragraph, then insert a tracked paragraph by Analyst.
    let base = Content {
        blocks: vec![Block::Paragraph {
            style: None,
            align: None,
            content: vec![Inline::text("Original sentence.")],
        }],
        table_styles: Vec::new(),
    };
    write_to_document(&mut doc, None, &base, &WriteOptions::default()).unwrap();

    let tracked = vec![Block::Paragraph {
        style: None,
        align: None,
        content: vec![Inline::text("Added by reviewer.")],
    }];
    let track_opts = WriteOptions {
        track: Some(Track::now("Analyst")),
        ..WriteOptions::default()
    };
    doc.insert(Place::End, &tracked, &track_opts).unwrap();

    let accepted = extract_content(
        &mut doc,
        &ExtractOptions {
            revisions: Revisions::Accepted,
            ..ExtractOptions::default()
        },
    )
    .unwrap();
    let rejected = extract_content(
        &mut doc,
        &ExtractOptions {
            revisions: Revisions::Rejected,
            ..ExtractOptions::default()
        },
    )
    .unwrap();
    let current = extract_content(
        &mut doc,
        &ExtractOptions {
            revisions: Revisions::Current,
            ..ExtractOptions::default()
        },
    )
    .unwrap();

    assert!(to_markdown(&accepted).contains("Added by reviewer."));
    assert!(!to_markdown(&rejected).contains("Added by reviewer."));
    assert!(to_markdown(&current).contains("Added by reviewer."));
}

#[test]
fn content_control_and_textbox_emit_keep_and_roundtrip_byte_for_byte() {
    let mut src = template();
    let main = src.main_part().to_string();
    {
        let tree = src.xml(&main).unwrap();
        let body = tree
            .child(tree.root_element(), Some(ns::W), "body")
            .unwrap()
            .unwrap();
        let sect_pr = tree.child(body, Some(ns::W), "sectPr").unwrap();

        // Inject a Siglum citation content control (`w:sdt`) with a stable `w14:paraId`.
        let sdt_xml = r#"<w:sdt xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml"><w:sdtPr><w:alias w:val="Citation"/><w:tag w:val="siglum:cite:smith2024"/></w:sdtPr><w:sdtContent><w:p w14:paraId="1A2B3C4D"><w:r><w:t>(Smith, 2024)</w:t></w:r></w:p></w:sdtContent></w:sdt>"#;
        let nodes = tree
            .parse_fragment(
                sdt_xml,
                &[
                    ("w", ns::W),
                    (
                        "w14",
                        "http://schemas.microsoft.com/office/word/2010/wordml",
                    ),
                ],
            )
            .unwrap();
        for n in nodes {
            if let Some(sp) = sect_pr {
                tree.insert_before(sp, n).unwrap();
            } else {
                tree.append(body, n).unwrap();
            }
        }
    }

    let extracted = extract_content(&mut src, &ExtractOptions::default()).unwrap();
    let keep_id = extracted
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Keep { id } => Some(id.clone()),
            _ => None,
        })
        .expect("content control should emit Block::Keep");

    let typ = to_typst(&extracted, None);
    assert!(
        typ.contains(&format!("#keep(\"{keep_id}\")")),
        "Typst should contain #keep(\"{keep_id}\"), got:\n{typ}"
    );

    // Now build a new document from template + extracted content using `src` as `--source`.
    let mut dst = template();
    write_to_document(
        &mut dst,
        Some(&mut src),
        &extracted,
        &WriteOptions::default(),
    )
    .unwrap();
    assert_xsd_valid(&mut dst, "kept sdt docx");

    // Verify the kept `w:sdt` survived intact with its exact tag, alias, and text!
    let controls = dst.views().unwrap().content_controls();
    assert_eq!(controls.len(), 1);
    assert_eq!(
        controls[0].control.tag.as_deref(),
        Some("siglum:cite:smith2024")
    );
    assert_eq!(controls[0].control.title.as_deref(), Some("Citation"));
    assert_eq!(controls[0].text, "(Smith, 2024)");

    // Also test fallback when `--source` is None and the kept block is in `--template` itself.
    let mut self_tpl = Document::from_bytes(src.to_bytes().unwrap()).unwrap();
    let only_keep = Content {
        blocks: vec![
            Block::Heading {
                level: 1,
                content: vec![Inline::text("Rebuilt")],
                label: None,
            },
            Block::Keep {
                id: keep_id.clone(),
            },
        ],
        table_styles: Vec::new(),
    };
    write_to_document(&mut self_tpl, None, &only_keep, &WriteOptions::default()).unwrap();
    assert_xsd_valid(&mut self_tpl, "kept sdt self-template fallback");
    assert_eq!(self_tpl.views().unwrap().content_controls().len(), 1);

    // Missing keep block ID returns a clean error without panicking.
    let mut empty_tpl = template();
    let missing = Content {
        blocks: vec![Block::Keep {
            id: "p:0000DEAD".into(),
        }],
        table_styles: Vec::new(),
    };
    let err = write_to_document(&mut empty_tpl, None, &missing, &WriteOptions::default())
        .expect_err("missing keep id should error");
    assert!(err.to_string().contains("not found"), "err: {err}");
}

#[test]
fn markdown_to_word_full_features_and_xsd_valid() {
    let md = "\
# Report Title {#sec-title}

A paragraph with **bold**, *italic*, ***both***, ~~struck~~, `inline_code`, H~2~O, x^2^, \
[Example](https://example.org), escaped \\*stars\\*, and a footnote[^fn1].

## Details

> A quoted remark from the field team.

```rust
let pairs = 42;
```

- First item
  - Nested bullet
- Second item

1. Step one
2. Step two

| Site | Visits | Pairs |
| :--- | :---: | ---: |
| North | 12 | 41.5 |
| South | 14 | 52.5 |

: Site counts {#tab-sites}

---

![Wren portrait](wren.png){#fig-wren}

[^fn1]: Measured at dawn.
";

    let content = from_markdown(md, &ContentLimits::default()).expect("parse markdown");

    // Verify key structures parsed cleanly.
    assert!(matches!(
        &content.blocks[0],
        Block::Heading {
            level: 1,
            label: Some(l),
            ..
        } if l == "sec-title"
    ));

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("wren.png"), wren_png()).unwrap();

    let mut doc = template();
    let opts = WriteOptions::for_content(&content, Some(dir.path().to_path_buf()));
    write_to_document(&mut doc, None, &content, &opts).unwrap();
    assert_xsd_valid(&mut doc, "markdown to word docx");

    let text = doc.views().unwrap().text(&Default::default());
    assert!(text.contains("Report Title"));
    assert!(text.contains("escaped *stars*"));
    assert!(text.contains("Site\tVisits\tPairs"));
    assert!(text.contains("North\t12\t41.5"));
    assert_eq!(doc.views().unwrap().notes().len(), 1);
    assert_eq!(doc.views().unwrap().images().len(), 1);
}

#[test]
fn markdown_enforces_content_limits() {
    let small_bytes = ContentLimits {
        max_bytes: 10,
        ..ContentLimits::default()
    };
    assert!(from_markdown("this string is longer than ten bytes", &small_bytes).is_err());

    let small_items = ContentLimits {
        max_items: 2,
        ..ContentLimits::default()
    };
    assert!(from_markdown("a\n\nb\n\nc\n\nd", &small_items).is_err());

    let small_depth = ContentLimits {
        max_depth: 2,
        ..ContentLimits::default()
    };
    assert!(from_markdown("- a\n  - b\n    - c\n      - d", &small_depth).is_err());
}

#[test]
fn typst_escaping_handles_all_special_characters() {
    let content = Content {
        blocks: vec![Block::Paragraph {
            style: None,
            align: None,
            content: vec![Inline::text(r#"Specials: # $ * _ ` < > @ \ [ ] ~ /"#)],
        }],
        table_styles: Vec::new(),
    };
    let typ = to_typst(&content, None);
    for ch in [
        '#', '$', '*', '_', '`', '<', '>', '@', '\\', '[', ']', '~', '/',
    ] {
        assert!(
            typ.contains(&format!("\\{ch}")),
            "expected escaped \\{ch} in:\n{typ}"
        );
    }
}
