//! Comprehensive tests for bidirectional `convert`:
//! - Word -> JSON / Typst / Markdown
//! - Markdown -> Word (with ContentLimits & ECMA-376 XSD validation)
//! - Word -> JSON -> Word round-trip (with XSD validation)
//! - `#keep` byte-for-byte preservation of content controls & text boxes (with XSD validation)

use crate::support;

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
                                    extra_lists: vec![],
                                },
                                ListItem {
                                    content: vec![Inline::text("Willow")],
                                    list: None,
                                    extra_lists: vec![],
                                },
                            ],
                        })),
                        extra_lists: vec![],
                    },
                    ListItem {
                        content: vec![Inline::text("South site")],
                        list: None,
                        extra_lists: vec![],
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

// ---------------------------------------------------------------------------
// Regression tests for PR #52 review findings (P1 #1-#4, P2 #5-#13)
// ---------------------------------------------------------------------------

#[test]
fn p1_1_keep_bookmark_collision_with_generated_heading_and_repeated_keep() {
    const W: &str = ns::W;
    const W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";

    let mut src = template();
    let src_main = src.main_part().to_string();
    {
        let tree = src.xml(&src_main).unwrap();
        let body = tree
            .child(tree.root_element(), Some(W), "body")
            .unwrap()
            .unwrap();
        let sect_pr = tree.child(body, Some(W), "sectPr").unwrap();
        let sdt_xml = concat!(
            r#"<w:sdt xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" "#,
            r#"xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml">"#,
            r#"<w:sdtPr><w:tag w:val="siglum:cite:ref1"/><w:id w:val="27"/></w:sdtPr>"#,
            r#"<w:sdtContent>"#,
            r#"<w:p w14:paraId="12345678" w14:textId="33333333">"#,
            r#"<w:bookmarkStart w:id="7" w:name="_Ref_sec-title"/>"#,
            r#"<w:r><w:t>Kept</w:t></w:r>"#,
            r#"<w:bookmarkEnd w:id="7"/>"#,
            r#"<w:r><w:t xml:space="preserve"> ref=</w:t></w:r>"#,
            r#"<w:fldSimple w:instr=" REF _Ref_sec-title "><w:r><w:t>Kept</w:t></w:r></w:fldSimple>"#,
            r#"</w:p></w:sdtContent></w:sdt>"#,
        );
        let nodes = tree
            .parse_fragment(sdt_xml, &[("w", W), ("w14", W14)])
            .unwrap();
        for n in nodes {
            if let Some(sp) = sect_pr {
                tree.insert_before(sp, n).unwrap();
            } else {
                tree.append(body, n).unwrap();
            }
        }
    }

    let keep_id = src
        .views()
        .unwrap()
        .blocks()
        .iter()
        .find(|b| b.kind == nebu_docx::BlockKind::ContentControl)
        .expect("find kept sdt block")
        .id
        .to_string();

    // Combine a generated heading with the same bookmark name (`sec-title`) AND
    // two repeated keeps of the same SDT block.
    let content = Content {
        blocks: vec![
            Block::Heading {
                level: 1,
                content: vec![Inline::text("New heading")],
                label: Some("sec-title".into()),
            },
            Block::Keep {
                id: keep_id.clone(),
            },
            Block::Keep { id: keep_id },
        ],
        table_styles: Vec::new(),
    };

    let mut out = template();
    write_to_document(&mut out, Some(&mut src), &content, &WriteOptions::default())
        .expect("write_to_document with colliding heading + repeated keep");
    assert_xsd_valid(&mut out, "p1_1_keep_bookmark_collision_and_repeat");

    let out_main = out.main_part().to_string();
    let tree = out.xml(&out_main).unwrap();

    let mut bm_start_ids = std::collections::HashSet::new();
    let mut bm_end_ids = std::collections::HashSet::new();
    let mut bm_names = std::collections::HashSet::new();
    let mut sdt_ids = std::collections::HashSet::new();
    let mut para_ids = std::collections::HashSet::new();

    for n in tree.descendants(tree.root_element()).unwrap() {
        let Some(name) = tree.name(n).unwrap() else {
            continue;
        };
        if name.namespace == Some(W) && name.local == "bookmarkStart" {
            let id = tree
                .attribute(n, Some(W), "id")
                .unwrap()
                .unwrap()
                .into_owned();
            let bm = tree
                .attribute(n, Some(W), "name")
                .unwrap()
                .unwrap()
                .into_owned();
            assert!(
                bm_start_ids.insert(id.clone()),
                "duplicate bookmarkStart id {id}"
            );
            assert!(
                bm_names.insert(bm.clone()),
                "duplicate bookmarkStart name {bm}"
            );
        } else if name.namespace == Some(W) && name.local == "bookmarkEnd" {
            let id = tree
                .attribute(n, Some(W), "id")
                .unwrap()
                .unwrap()
                .into_owned();
            assert!(
                bm_end_ids.insert(id.clone()),
                "duplicate bookmarkEnd id {id}"
            );
        } else if name.namespace == Some(W) && name.local == "sdtPr" {
            if let Some(id_el) = tree.child(n, Some(W), "id").unwrap() {
                let val = tree
                    .attribute(id_el, Some(W), "val")
                    .unwrap()
                    .unwrap()
                    .into_owned();
                assert!(sdt_ids.insert(val.clone()), "duplicate w:sdtPr/w:id {val}");
            }
        } else if name.namespace == Some(W)
            && name.local == "p"
            && let Some(pid) = tree.attribute(n, Some(W14), "paraId").unwrap()
        {
            assert!(
                para_ids.insert(pid.to_string()),
                "duplicate w14:paraId {pid}"
            );
        }
    }

    assert_eq!(bm_start_ids.len(), 3, "heading + 2 kept bookmarks");
    assert_eq!(
        bm_start_ids, bm_end_ids,
        "every bookmarkStart has matching end"
    );
    assert_eq!(sdt_ids.len(), 2, "two distinct sdtPr ids");

    // Verify kept REF fields still evaluate to "Kept", NOT "New headingKept".
    let text = out
        .views()
        .unwrap()
        .text(&nebu_docx::TextOptions::default());
    assert!(
        !text.contains("New headingKept"),
        "REF field was corrupted by bookmark aliasing: {text}"
    );
    assert!(text.contains("ref=Kept"), "kept REF result missing: {text}");
}

#[test]
fn p1_2_keep_footnote_paragraph_with_inherited_w14_namespaces() {
    let corpus_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/written");
    for file in ["parts-added.docx", "equations.docx"] {
        let mut src = Document::open(corpus_dir.join(file)).expect(file);
        // Find a paragraph block that references a footnote.
        let keep_id = src
            .views()
            .unwrap()
            .blocks()
            .iter()
            .find(|b| {
                b.kind == nebu_docx::BlockKind::Paragraph
                    && b.content
                        .iter()
                        .any(|i| matches!(i, nebu_docx::Inline::NoteReference { .. }))
            })
            .unwrap_or_else(|| panic!("no footnote paragraph in {file}"))
            .id
            .to_string();

        let content = Content {
            blocks: vec![Block::Keep { id: keep_id }],
            table_styles: Vec::new(),
        };
        let mut out = template();
        write_to_document(&mut out, Some(&mut src), &content, &WriteOptions::default())
            .unwrap_or_else(|e| panic!("keep footnote from {file} failed: {e}"));
        assert_xsd_valid(&mut out, file);

        let notes = out.views().unwrap().notes();
        assert!(
            !notes.is_empty(),
            "{file}: imported footnote must exist in destination notes view"
        );
    }
}

#[test]
fn p1_3_revision_mode_table_rows_and_paragraph_mark_joining() {
    const W: &str = ns::W;

    // 1. Deleted table row (`w:trPr/w:del`)
    let mut doc = template();
    let main = doc.main_part().to_string();
    {
        let tree = doc.xml(&main).unwrap();
        let body = tree
            .child(tree.root_element(), Some(W), "body")
            .unwrap()
            .unwrap();
        for ch in tree.children(body).unwrap().collect::<Vec<_>>() {
            if !tree.is(ch, Some(W), "sectPr").unwrap() {
                tree.detach(ch).unwrap();
            }
        }
        let sect_pr = tree.child(body, Some(W), "sectPr").unwrap();
        let tbl_xml = concat!(
            r#"<w:tbl xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">"#,
            r#"<w:tr><w:tc><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc></w:tr>"#,
            r#"<w:tr><w:trPr><w:del w:id="1" w:author="Max" w:date="2026-01-01T00:00:00Z"/></w:trPr>"#,
            r#"<w:tc><w:p><w:del w:id="2" w:author="Max" w:date="2026-01-01T00:00:00Z"><w:r><w:delText>Deleted</w:delText></w:r></w:del></w:p></w:tc></w:tr>"#,
            r#"<w:tr><w:tc><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc></w:tr>"#,
            r#"</w:tbl>"#,
        );
        for n in tree.parse_fragment(tbl_xml, &[("w", W)]).unwrap() {
            if let Some(sp) = sect_pr {
                tree.insert_before(sp, n).unwrap();
            } else {
                tree.append(body, n).unwrap();
            }
        }
    }

    let acc = extract_content(
        &mut doc,
        &ExtractOptions {
            revisions: Revisions::Accepted,
            ..Default::default()
        },
    )
    .unwrap();
    let rej = extract_content(
        &mut doc,
        &ExtractOptions {
            revisions: Revisions::Rejected,
            ..Default::default()
        },
    )
    .unwrap();
    let cur = extract_content(
        &mut doc,
        &ExtractOptions {
            revisions: Revisions::Current,
            ..Default::default()
        },
    )
    .unwrap();

    let row_count = |c: &Content| match &c.blocks[0] {
        Block::Table(t) => t.rows.len(),
        other => panic!("expected table, got {other:?}"),
    };
    assert_eq!(row_count(&acc), 2, "accepted omits deleted row");
    assert_eq!(row_count(&rej), 3, "rejected retains deleted row");
    assert_eq!(row_count(&cur), 3, "current retains deleted row");

    // 2. Deleted paragraph mark (`w:pPr/w:rPr/w:del`) joins paragraphs under Accepted.
    let mut pdoc = template();
    let pmain = pdoc.main_part().to_string();
    {
        let tree = pdoc.xml(&pmain).unwrap();
        let body = tree
            .child(tree.root_element(), Some(W), "body")
            .unwrap()
            .unwrap();
        for ch in tree.children(body).unwrap().collect::<Vec<_>>() {
            if !tree.is(ch, Some(W), "sectPr").unwrap() {
                tree.detach(ch).unwrap();
            }
        }
        let sect_pr = tree.child(body, Some(W), "sectPr").unwrap();
        let ps_xml = concat!(
            r#"<w:p xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">"#,
            r#"<w:pPr><w:rPr><w:del w:id="1" w:author="Max" w:date="2026-01-01T00:00:00Z"/></w:rPr></w:pPr>"#,
            r#"<w:r><w:t>First</w:t></w:r></w:p>"#,
            r#"<w:p xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">"#,
            r#"<w:r><w:t>Second</w:t></w:r></w:p>"#,
        );
        for n in tree.parse_fragment(ps_xml, &[("w", W)]).unwrap() {
            if let Some(sp) = sect_pr {
                tree.insert_before(sp, n).unwrap();
            } else {
                tree.append(body, n).unwrap();
            }
        }
    }

    let p_acc = extract_content(
        &mut pdoc,
        &ExtractOptions {
            revisions: Revisions::Accepted,
            ..Default::default()
        },
    )
    .unwrap();
    let p_rej = extract_content(
        &mut pdoc,
        &ExtractOptions {
            revisions: Revisions::Rejected,
            ..Default::default()
        },
    )
    .unwrap();
    let p_cur = extract_content(
        &mut pdoc,
        &ExtractOptions {
            revisions: Revisions::Current,
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(
        p_acc.blocks.len(),
        1,
        "accepted joins deleted paragraph mark"
    );
    assert_eq!(p_rej.blocks.len(), 2, "rejected keeps two paragraphs");
    assert_eq!(p_cur.blocks.len(), 2, "current keeps two paragraphs");
}

#[test]
fn p1_4_content_control_inside_table_cell_is_kept() {
    const W: &str = ns::W;
    let mut src = template();
    let main = src.main_part().to_string();
    {
        let tree = src.xml(&main).unwrap();
        let body = tree
            .child(tree.root_element(), Some(W), "body")
            .unwrap()
            .unwrap();
        for ch in tree.children(body).unwrap().collect::<Vec<_>>() {
            if !tree.is(ch, Some(W), "sectPr").unwrap() {
                tree.detach(ch).unwrap();
            }
        }
        let sect_pr = tree.child(body, Some(W), "sectPr").unwrap();
        let tbl_xml = concat!(
            r#"<w:tbl xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">"#,
            r#"<w:tblPr/><w:tblGrid><w:gridCol w:w="4000"/></w:tblGrid>"#,
            r#"<w:tr><w:tc>"#,
            r#"<w:sdt><w:sdtPr><w:tag w:val="siglum:cite:smith2025"/><w:id w:val="99"/></w:sdtPr>"#,
            r#"<w:sdtContent><w:p><w:bookmarkStart w:id="5" w:name="cell_bm"/>"#,
            r#"<w:r><w:t>(Smith, 2025)</w:t></w:r><w:bookmarkEnd w:id="5"/></w:p></w:sdtContent></w:sdt>"#,
            r#"</w:tc></w:tr></w:tbl>"#,
        );
        for n in tree.parse_fragment(tbl_xml, &[("w", W)]).unwrap() {
            if let Some(sp) = sect_pr {
                tree.insert_before(sp, n).unwrap();
            } else {
                tree.append(body, n).unwrap();
            }
        }
    }

    let extracted = extract_content(&mut src, &ExtractOptions::default()).unwrap();
    assert!(
        matches!(extracted.blocks.as_slice(), [Block::Keep { .. }]),
        "expected table with cell SDT to be extracted as Block::Keep, got {:?}",
        extracted.blocks
    );

    let mut out = template();
    write_to_document(
        &mut out,
        Some(&mut src),
        &extracted,
        &WriteOptions::default(),
    )
    .unwrap();
    assert_xsd_valid(&mut out, "p1_4_cell_sdt_keep");

    let controls = out.views().unwrap().content_controls();
    assert_eq!(controls.len(), 1);
    assert_eq!(
        controls[0].control.tag.as_deref(),
        Some("siglum:cite:smith2025")
    );
    assert_eq!(controls[0].text, "(Smith, 2025)");
}

#[test]
fn p2_5_plain_text_prefixes_and_math_refs_roundtrip_as_paragraphs() {
    let lines = [
        "# heading",
        "$x$",
        "1. item",
        "- item",
        "= heading",
        "@fig-example",
    ];
    let content = Content {
        blocks: lines
            .iter()
            .map(|s| Block::Paragraph {
                style: None,
                align: None,
                content: vec![Inline::text(s)],
            })
            .collect(),
        table_styles: Vec::new(),
    };

    // Markdown round-trip
    let md = to_markdown(&content);
    let parsed_md = from_markdown(&md, &ContentLimits::default()).unwrap();
    assert_eq!(parsed_md.blocks.len(), lines.len(), "md:\n{md}");
    for (expected, blk) in lines.iter().zip(&parsed_md.blocks) {
        match blk {
            Block::Paragraph { content, .. } => {
                assert_eq!(
                    content,
                    &vec![Inline::text(expected)],
                    "md corrupted `{expected}`:\n{md}"
                );
            }
            other => panic!("expected Paragraph for `{expected}`, got {other:?}\nmd:\n{md}"),
        }
    }

    // Typst escaping check
    let typ = to_typst(&content, None);
    assert!(typ.contains("\\= heading"), "typ:\n{typ}");
    assert!(typ.contains("\\- item"), "typ:\n{typ}");
    assert!(typ.contains("1\\. item"), "typ:\n{typ}");
    assert!(typ.contains("\\$x\\$"), "typ:\n{typ}");
    assert!(typ.contains("\\@fig-example"), "typ:\n{typ}");
}

#[test]
fn p2_6_typst_emitter_handles_backticks_in_code() {
    let content = Content {
        blocks: vec![Block::Paragraph {
            style: None,
            align: None,
            content: vec![Inline::Text {
                text: "abc`def".into(),
                marks: Marks {
                    code: true,
                    ..Marks::default()
                },
            }],
        }],
        table_styles: Vec::new(),
    };
    let typ = to_typst(&content, None);
    assert!(
        !typ.contains("``abc"),
        "must not emit invalid 2-backtick Typst fence: {typ}"
    );
    assert!(typ.contains(r#"#raw("abc`def")"#), "typ:\n{typ}");
}

#[test]
fn p2_7_markdown_links_and_images_balanced_parens_and_titles() {
    let md = "[link](https://example.com/a_(b)) and [titled](https://example.com/x \"Link Title\")\n\n![cap](a(b).png)\n\n![wren](wren.png \"Wren Title\")\n";
    let parsed = from_markdown(md, &ContentLimits::default()).unwrap();
    assert_eq!(parsed.blocks.len(), 3);

    if let Block::Paragraph { content, .. } = &parsed.blocks[0] {
        assert!(matches!(
            &content[0],
            Inline::Link {
                target: LinkTarget::Url(u),
                ..
            } if u == "https://example.com/a_(b)"
        ));
        assert!(matches!(
            &content[2],
            Inline::Link {
                target: LinkTarget::Url(u),
                ..
            } if u == "https://example.com/x"
        ));
    } else {
        panic!("expected paragraph");
    }

    if let Block::Figure { image, .. } = &parsed.blocks[1] {
        assert_eq!(image.source, Source::File("a(b).png".into()));
    } else {
        panic!("expected figure");
    }

    if let Block::Figure { image, .. } = &parsed.blocks[2] {
        assert_eq!(image.source, Source::File("wren.png".into()));
        assert_eq!(image.title.as_deref(), Some("Wren Title"));
    } else {
        panic!("expected figure with title");
    }

    // Round-trip through emitter and back.
    let re_md = to_markdown(&parsed);
    let reparsed = from_markdown(&re_md, &ContentLimits::default()).unwrap();
    assert_eq!(reparsed, parsed, "re_md:\n{re_md}");
}

#[test]
fn p2_8_nested_table_order_header_and_markdown_output() {
    const W: &str = ns::W;
    let mut doc = template();
    let main = doc.main_part().to_string();
    {
        let tree = doc.xml(&main).unwrap();
        let body = tree
            .child(tree.root_element(), Some(W), "body")
            .unwrap()
            .unwrap();
        for ch in tree.children(body).unwrap().collect::<Vec<_>>() {
            if !tree.is(ch, Some(W), "sectPr").unwrap() {
                tree.detach(ch).unwrap();
            }
        }
        let sect_pr = tree.child(body, Some(W), "sectPr").unwrap();
        let tbl_xml = concat!(
            r#"<w:tbl xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">"#,
            r#"<w:tr><w:tc>"#,
            r#"<w:p><w:r><w:t>Before</w:t></w:r></w:p>"#,
            r#"<w:tbl><w:tr><w:trPr><w:tblHeader/></w:trPr><w:tc><w:p><w:r><w:t>Inner</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#,
            r#"<w:p><w:r><w:t>After</w:t></w:r></w:p>"#,
            r#"</w:tc></w:tr></w:tbl>"#,
        );
        for n in tree.parse_fragment(tbl_xml, &[("w", W)]).unwrap() {
            if let Some(sp) = sect_pr {
                tree.insert_before(sp, n).unwrap();
            } else {
                tree.append(body, n).unwrap();
            }
        }
    }

    let extracted = extract_content(&mut doc, &ExtractOptions::default()).unwrap();
    let Block::Table(outer) = &extracted.blocks[0] else {
        panic!("expected outer table");
    };
    let cell = &outer.rows[0].cells[0];
    assert_eq!(cell.content.len(), 3);
    assert!(
        matches!(&cell.content[0], Block::Paragraph { content, .. } if content == &[Inline::text("Before")])
    );
    let Block::Table(inner) = &cell.content[1] else {
        panic!("expected nested table in middle, got {:?}", cell.content);
    };
    assert_eq!(inner.header_rows, 1, "nested header row flag preserved");
    assert!(
        matches!(&cell.content[2], Block::Paragraph { content, .. } if content == &[Inline::text("After")])
    );

    let md = to_markdown(&extracted);
    let pos_before = md.find("Before").expect("Before in md");
    let pos_inner = md.find("Inner").expect("Inner in md");
    let pos_after = md.find("After").expect("After in md");
    assert!(
        pos_before < pos_inner && pos_inner < pos_after,
        "md lost or reordered nested table:\n{md}"
    );
}

#[test]
fn p2_9_pack_emits_named_style_and_kind_vocabulary() {
    let pack_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/report.pack.toml");
    let pack = nebu_docx::Pack::from_file(&pack_path).expect("load report.pack.toml");

    let content = Content {
        blocks: vec![
            Block::Paragraph {
                style: Some("Title".into()),
                align: None,
                content: vec![Inline::text("Annual Survey")],
            },
            Block::Table(Table {
                rows: vec![Row {
                    cells: vec![Cell::new(vec![Block::Paragraph {
                        style: None,
                        align: None,
                        content: vec![Inline::text("Cell")],
                    }])],
                }],
                header_rows: 0,
                first_column: false,
                style: Some("Custom Table".into()),
                widths: None,
                caption: None,
                label: None,
            }),
        ],
        table_styles: Vec::new(),
    };

    let with_pack = to_typst(&content, Some(&pack));
    let without_pack = to_typst(&content, None);
    assert_ne!(with_pack, without_pack, "pack must affect emitted Typst");
    assert!(
        with_pack.contains(r#"#styled("Title", kind: "title")[Annual Survey]"#),
        "with_pack:\n{with_pack}"
    );
    assert!(
        with_pack.contains(r#"#styled("Custom Table")["#),
        "with_pack:\n{with_pack}"
    );
}

#[test]
fn p2_10_omml_cube_root_and_delimiters_preserved() {
    let cube_root = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:rad><m:deg><m:r><m:t>3</m:t></m:r></m:deg><m:e><m:r><m:t>x</m:t></m:r></m:e></m:rad></m:oMath>"#;
    let brackets = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:d><m:dPr><m:begChr m:val="["/><m:endChr m:val="]"/></m:dPr><m:e><m:r><m:t>a</m:t></m:r></m:e></m:d></m:oMath>"#;
    let content = Content {
        blocks: vec![
            Block::Equation {
                math: Math::omml(cube_root),
                label: None,
            },
            Block::Equation {
                math: Math::omml(brackets),
                label: None,
            },
        ],
        table_styles: Vec::new(),
    };

    let typ = to_typst(&content, None);
    let md = to_markdown(&content);
    assert!(typ.contains("root(3, x)"), "typ:\n{typ}");
    assert!(!typ.contains("sqrt(x)"), "typ:\n{typ}");
    assert!(md.contains("root(3, x)"), "md:\n{md}");
    assert!(typ.contains("lr([a])"), "typ:\n{typ}");
}

#[test]
fn p2_11_keep_preserves_noncolliding_w14_para_and_text_ids() {
    const W: &str = ns::W;
    const W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
    const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";

    let mut src = template();
    let src_main = src.main_part().to_string();
    {
        let tree = src.xml(&src_main).unwrap();
        let body = tree
            .child(tree.root_element(), Some(W), "body")
            .unwrap()
            .unwrap();
        let sect_pr = tree.child(body, Some(W), "sectPr").unwrap();
        let sdt_xml = concat!(
            r#"<w:sdt xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" "#,
            r#"xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml">"#,
            r#"<w:sdtPr><w:tag w:val="ext:meta"/><w:id w:val="42"/></w:sdtPr>"#,
            r#"<w:sdtContent><w:p w14:paraId="12345678" w14:textId="33333333">"#,
            r#"<w:r><w:t>Metadata intact</w:t></w:r></w:p></w:sdtContent></w:sdt>"#,
        );
        for n in tree
            .parse_fragment(sdt_xml, &[("w", W), ("w14", W14)])
            .unwrap()
        {
            if let Some(sp) = sect_pr {
                tree.insert_before(sp, n).unwrap();
            } else {
                tree.append(body, n).unwrap();
            }
        }
    }

    let keep_id = src
        .views()
        .unwrap()
        .blocks()
        .iter()
        .find(|b| b.kind == nebu_docx::BlockKind::ContentControl)
        .unwrap()
        .id
        .to_string();

    let mut out = template();
    let content = Content {
        blocks: vec![Block::Keep { id: keep_id }],
        table_styles: Vec::new(),
    };
    write_to_document(&mut out, Some(&mut src), &content, &WriteOptions::default()).unwrap();
    assert_xsd_valid(&mut out, "p2_11_w14_metadata_preserved");

    let out_main = out.main_part().to_string();
    let tree = out.xml(&out_main).unwrap();
    let root = tree.root_element();
    let ign = tree
        .attribute(root, Some(MC), "Ignorable")
        .unwrap()
        .expect("mc:Ignorable must be set on root");
    assert!(ign.split_whitespace().any(|p| p == "w14"), "ign={ign}");

    let mut found_para_id = false;
    let mut found_text_id = false;
    for n in tree.descendants(root).unwrap() {
        if tree.is(n, Some(W), "p").unwrap() {
            if tree.attribute(n, Some(W14), "paraId").unwrap().as_deref() == Some("12345678") {
                found_para_id = true;
            }
            if tree.attribute(n, Some(W14), "textId").unwrap().as_deref() == Some("33333333") {
                found_text_id = true;
            }
        }
    }
    assert!(found_para_id, "w14:paraId=12345678 must be preserved");
    assert!(found_text_id, "w14:textId=33333333 must be preserved");
}

#[test]
fn p2_12_markdown_code_span_matches_exact_backtick_run_length() {
    let md = "``a```b``\n";
    let parsed = from_markdown(md, &ContentLimits::default()).unwrap();
    let Block::Paragraph { content, .. } = &parsed.blocks[0] else {
        panic!("expected paragraph");
    };
    assert_eq!(
        content,
        &vec![Inline::Text {
            text: "a```b".into(),
            marks: Marks {
                code: true,
                ..Marks::default()
            },
        }]
    );
}

#[test]
fn p2_13_markdown_nested_list_type_change_preserves_hierarchy_and_orderedness() {
    let md = "- A\n  - B\n  1. C\n- D\n";
    let parsed = from_markdown(md, &ContentLimits::default()).unwrap();
    assert_eq!(
        parsed.blocks.len(),
        1,
        "A and D must remain in one top-level list: {parsed:?}"
    );
    let Block::List(outer) = &parsed.blocks[0] else {
        panic!("expected single outer list");
    };
    assert!(!outer.ordered);
    assert_eq!(outer.items.len(), 2);
    assert_eq!(outer.items[0].content, vec![Inline::text("A")]);
    assert_eq!(outer.items[1].content, vec![Inline::text("D")]);

    let sub0 = outer.items[0].list.as_ref().expect("nested bullet B");
    assert!(!sub0.ordered);
    assert_eq!(sub0.items.len(), 1);
    assert_eq!(sub0.items[0].content, vec![Inline::text("B")]);

    assert_eq!(
        outer.items[0].extra_lists.len(),
        1,
        "C must remain a child list of A"
    );
    let sub1 = &outer.items[0].extra_lists[0];
    assert!(sub1.ordered, "C must remain ordered");
    assert_eq!(sub1.items.len(), 1);
    assert_eq!(sub1.items[0].content, vec![Inline::text("C")]);

    // Round-trip through Markdown, JSON, and DOCX.
    let emitted_md = to_markdown(&parsed);
    let reparsed = from_markdown(&emitted_md, &ContentLimits::default()).unwrap();
    assert_eq!(reparsed, parsed);

    let json = serde_json::to_string(&parsed).unwrap();
    let from_json = Content::from_json(json.as_bytes()).unwrap();
    assert_eq!(from_json, parsed);

    let mut doc = template();
    write_to_document(&mut doc, None, &parsed, &WriteOptions::default()).unwrap();
    assert_xsd_valid(&mut doc, "p2_13 nested mixed list");
    let bytes = doc.to_bytes().unwrap();
    let mut reopened = Document::from_bytes(bytes).unwrap();
    let extracted = extract_content(&mut reopened, &ExtractOptions::default()).unwrap();
    assert_eq!(extracted.blocks.len(), 1);
    let Block::List(doc_outer) = &extracted.blocks[0] else {
        panic!("expected single list after DOCX round-trip: {extracted:?}");
    };
    assert!(!doc_outer.ordered);
    assert_eq!(doc_outer.items.len(), 2);
    assert_eq!(doc_outer.items[0].content, vec![Inline::text("A")]);
    assert_eq!(doc_outer.items[1].content, vec![Inline::text("D")]);
    assert!(!doc_outer.items[0].list.as_ref().unwrap().ordered);
    assert_eq!(
        doc_outer.items[0].list.as_ref().unwrap().items[0].content,
        vec![Inline::text("B")]
    );
    assert_eq!(doc_outer.items[0].extra_lists.len(), 1);
    assert!(doc_outer.items[0].extra_lists[0].ordered);
    assert_eq!(
        doc_outer.items[0].extra_lists[0].items[0].content,
        vec![Inline::text("C")]
    );
}

#[test]
fn r2_p1_1_cross_paragraph_bookmark_preserved_repeated_and_partial() {
    let mut src = template();
    let main = src.main_part().to_string();
    {
        let tree = src.xml(&main).unwrap();
        let body = tree
            .child(tree.root_element(), Some(ns::W), "body")
            .unwrap()
            .unwrap();
        let sect = tree.child(body, Some(ns::W), "sectPr").unwrap();
        let existing: Vec<_> = tree.children(body).unwrap().collect();
        for ch in existing {
            if Some(ch) != sect {
                tree.detach(ch).unwrap();
            }
        }
        let frag = r#"<w:p><w:bookmarkStart w:id="7" w:name="Across"/><w:r><w:t>First</w:t></w:r></w:p><w:p><w:r><w:t>Second</w:t></w:r><w:bookmarkEnd w:id="7"/></w:p>"#;
        let nodes = tree.parse_fragment(frag, &[("w", ns::W)]).unwrap();
        for n in nodes {
            if let Some(s) = sect {
                tree.insert_before(s, n).unwrap();
            } else {
                tree.append(body, n).unwrap();
            }
        }
    }
    assert_xsd_valid(&mut src, "cross-bookmark source");

    // Case 1: keep both paragraphs -> bookmarkStart and bookmarkEnd must stay paired.
    let mut out = template();
    let content = Content {
        blocks: vec![
            Block::Keep { id: "#0".into() },
            Block::Keep { id: "#1".into() },
        ],
        table_styles: vec![],
    };
    write_to_document(&mut out, Some(&mut src), &content, &WriteOptions::default()).unwrap();
    assert_xsd_valid(&mut out, "cross-bookmark kept pair");
    let out_main = out.main_part().to_string();
    let out_xml = String::from_utf8(out.xml(&out_main).unwrap().to_bytes()).unwrap();
    assert!(
        out_xml.contains("w:bookmarkStart"),
        "missing bookmarkStart: {out_xml}"
    );
    assert!(
        out_xml.contains("w:bookmarkEnd"),
        "missing bookmarkEnd: {out_xml}"
    );
    assert!(out_xml.contains("w:name=\"Across\""));

    // Case 2: repeated pair [#0, #1, #0, #1] -> two distinct bookmark IDs and names.
    let mut out_rep = template();
    let content_rep = Content {
        blocks: vec![
            Block::Keep { id: "#0".into() },
            Block::Keep { id: "#1".into() },
            Block::Keep { id: "#0".into() },
            Block::Keep { id: "#1".into() },
        ],
        table_styles: vec![],
    };
    write_to_document(
        &mut out_rep,
        Some(&mut src),
        &content_rep,
        &WriteOptions::default(),
    )
    .unwrap();
    assert_xsd_valid(&mut out_rep, "cross-bookmark repeated pair");
    let rep_main = out_rep.main_part().to_string();
    let rep_tree = out_rep.xml(&rep_main).unwrap();
    let mut starts = Vec::new();
    let mut ends = Vec::new();
    for n in rep_tree.descendants(rep_tree.root_element()).unwrap() {
        let Some(nm) = rep_tree.name(n).unwrap() else {
            continue;
        };
        if nm.namespace == Some(ns::W) && nm.local == "bookmarkStart" {
            let id = rep_tree
                .attribute(n, Some(ns::W), "id")
                .unwrap()
                .unwrap()
                .into_owned();
            let name = rep_tree
                .attribute(n, Some(ns::W), "name")
                .unwrap()
                .unwrap()
                .into_owned();
            starts.push((id, name));
        } else if nm.namespace == Some(ns::W) && nm.local == "bookmarkEnd" {
            let id = rep_tree
                .attribute(n, Some(ns::W), "id")
                .unwrap()
                .unwrap()
                .into_owned();
            ends.push(id);
        }
    }
    assert_eq!(starts.len(), 2, "starts={starts:?}");
    assert_eq!(ends.len(), 2, "ends={ends:?}");
    assert_ne!(starts[0].0, starts[1].0, "duplicate bookmark IDs");
    assert_ne!(starts[0].1, starts[1].1, "duplicate bookmark names");
    assert_eq!(starts[0].0, ends[0]);
    assert_eq!(starts[1].0, ends[1]);

    // Case 3: partial selection [#0] only -> start is auto-closed with matching end.
    let mut out_start = template();
    let content_start = Content {
        blocks: vec![Block::Keep { id: "#0".into() }],
        table_styles: vec![],
    };
    write_to_document(
        &mut out_start,
        Some(&mut src),
        &content_start,
        &WriteOptions::default(),
    )
    .unwrap();
    assert_xsd_valid(&mut out_start, "cross-bookmark start-only");
    let out_start_main = out_start.main_part().to_string();
    let s_xml = String::from_utf8(out_start.xml(&out_start_main).unwrap().to_bytes()).unwrap();
    assert_eq!(s_xml.matches("w:bookmarkStart").count(), 1);
    assert_eq!(s_xml.matches("w:bookmarkEnd").count(), 1);

    // Case 4: partial selection [#1] only -> orphan end is omitted.
    let mut out_end = template();
    let content_end = Content {
        blocks: vec![Block::Keep { id: "#1".into() }],
        table_styles: vec![],
    };
    write_to_document(
        &mut out_end,
        Some(&mut src),
        &content_end,
        &WriteOptions::default(),
    )
    .unwrap();
    assert_xsd_valid(&mut out_end, "cross-bookmark end-only");
    let out_end_main = out_end.main_part().to_string();
    let e_xml = String::from_utf8(out_end.xml(&out_end_main).unwrap().to_bytes()).unwrap();
    assert_eq!(e_xml.matches("w:bookmarkStart").count(), 0);
    assert_eq!(e_xml.matches("w:bookmarkEnd").count(), 0);
}

#[test]
fn r2_p1_2_split_and_nested_complex_fields_remap_renamed_bookmark() {
    let mut src = template();
    let main = src.main_part().to_string();
    {
        let tree = src.xml(&main).unwrap();
        let body = tree
            .child(tree.root_element(), Some(ns::W), "body")
            .unwrap()
            .unwrap();
        let sect = tree.child(body, Some(ns::W), "sectPr").unwrap();
        let existing: Vec<_> = tree.children(body).unwrap().collect();
        for ch in existing {
            if Some(ch) != sect {
                tree.detach(ch).unwrap();
            }
        }
        let sdt = r#"<w:sdt>
  <w:sdtPr><w:id w:val="101"/></w:sdtPr>
  <w:sdtContent>
    <w:p>
      <w:bookmarkStart w:id="5" w:name="_Ref_sec-title"/>
      <w:r><w:t>Kept</w:t></w:r>
      <w:bookmarkEnd w:id="5"/>
      <w:r><w:t xml:space="preserve"> ref: </w:t></w:r>
      <w:r><w:fldChar w:fldCharType="begin"/></w:r>
      <w:r><w:instrText xml:space="preserve"> REF _Ref_sec-</w:instrText></w:r>
      <w:r><w:instrText xml:space="preserve">title </w:instrText></w:r>
      <w:r><w:fldChar w:fldCharType="separate"/></w:r>
      <w:r><w:t>Kept</w:t></w:r>
      <w:r><w:fldChar w:fldCharType="end"/></w:r>
      <w:r><w:fldChar w:fldCharType="begin"/></w:r>
      <w:r><w:instrText xml:space="preserve"> PAGEREF "_Ref_sec-</w:instrText></w:r>
      <w:r><w:instrText xml:space="preserve">title" \h </w:instrText></w:r>
      <w:r><w:fldChar w:fldCharType="separate"/></w:r>
      <w:r><w:t>1</w:t></w:r>
      <w:r><w:fldChar w:fldCharType="end"/></w:r>
      <w:r><w:fldChar w:fldCharType="begin"/></w:r>
      <w:r><w:instrText xml:space="preserve"> HYPERLINK \l "_Ref_sec-</w:instrText></w:r>
      <w:r><w:instrText xml:space="preserve">title" </w:instrText></w:r>
      <w:r><w:fldChar w:fldCharType="separate"/></w:r>
      <w:r><w:t>Link</w:t></w:r>
      <w:r><w:fldChar w:fldCharType="end"/></w:r>
      <w:r><w:fldChar w:fldCharType="begin"/></w:r>
      <w:r><w:instrText xml:space="preserve"> HYPERLINK \l "</w:instrText></w:r>
      <w:r><w:fldChar w:fldCharType="begin"/></w:r>
      <w:r><w:instrText xml:space="preserve"> REF _Ref_sec-</w:instrText></w:r>
      <w:r><w:instrText xml:space="preserve">title </w:instrText></w:r>
      <w:r><w:fldChar w:fldCharType="separate"/></w:r>
      <w:r><w:t>Kept</w:t></w:r>
      <w:r><w:fldChar w:fldCharType="end"/></w:r>
      <w:r><w:instrText xml:space="preserve">" </w:instrText></w:r>
      <w:r><w:fldChar w:fldCharType="separate"/></w:r>
      <w:r><w:t>Nested</w:t></w:r>
      <w:r><w:fldChar w:fldCharType="end"/></w:r>
    </w:p>
  </w:sdtContent>
</w:sdt>"#;
        let nodes = tree.parse_fragment(sdt, &[("w", ns::W)]).unwrap();
        for n in nodes {
            if let Some(s) = sect {
                tree.insert_before(s, n).unwrap();
            } else {
                tree.append(body, n).unwrap();
            }
        }
    }
    assert_xsd_valid(&mut src, "split-field source");

    let mut out = template();
    let content = Content {
        blocks: vec![
            Block::Heading {
                level: 1,
                content: vec![Inline::text("New heading")],
                label: Some("sec-title".into()),
            },
            Block::Keep { id: "#0".into() },
        ],
        table_styles: vec![],
    };
    write_to_document(&mut out, Some(&mut src), &content, &WriteOptions::default()).unwrap();
    assert_xsd_valid(&mut out, "split-field output");

    let out_main = out.main_part().to_string();
    let out_xml = String::from_utf8(out.xml(&out_main).unwrap().to_bytes()).unwrap();
    assert!(out_xml.contains("w:name=\"_Ref_sec-title_keep1\""));
    assert!(
        out_xml.contains("REF _Ref_sec-title_keep1"),
        "REF not rewritten: {out_xml}"
    );
    assert!(
        out_xml.contains("PAGEREF \"_Ref_sec-title_keep1\""),
        "PAGEREF not rewritten: {out_xml}"
    );
    assert!(
        out_xml.contains("HYPERLINK \\l \"_Ref_sec-title_keep1\""),
        "HYPERLINK not rewritten: {out_xml}"
    );
    // update_fields must have kept the cached result as "Kept", NOT "New heading".
    assert_eq!(
        out_xml.matches(">New heading<").count(),
        1,
        "REF field pointed to heading: {out_xml}"
    );
}

#[test]
fn r2_p1_3_repeated_footnotes_and_endnotes_remap_internal_identities() {
    let base = template();
    let base_bytes = base.to_bytes().unwrap();
    const W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
    let fn_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
             xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml"
             xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"
             mc:Ignorable="w14">
  <w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote>
  <w:footnote w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:footnote>
  <w:footnote w:id="2">
    <w:p w14:paraId="12345678">
      <w:bookmarkStart w:id="7" w:name="NoteBm"/>
      <w:r><w:t>Note text</w:t></w:r>
      <w:bookmarkEnd w:id="7"/>
      <w:r><w:fldChar w:fldCharType="begin"/></w:r>
      <w:r><w:instrText xml:space="preserve"> REF Note</w:instrText></w:r>
      <w:r><w:instrText xml:space="preserve">Bm </w:instrText></w:r>
      <w:r><w:fldChar w:fldCharType="separate"/></w:r>
      <w:r><w:t>Note text</w:t></w:r>
      <w:r><w:fldChar w:fldCharType="end"/></w:r>
    </w:p>
  </w:footnote>
</w:footnotes>"#;
    let mut patched = Vec::new();
    {
        use std::io::{Cursor, Read, Write};
        let mut reader = zip::ZipArchive::new(Cursor::new(&base_bytes)).unwrap();
        let mut writer = zip::ZipWriter::new(Cursor::new(&mut patched));
        for i in 0..reader.len() {
            let mut f = reader.by_index(i).unwrap();
            let name = f.name().unwrap().into_owned();
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            writer.start_file(&name, opts).unwrap();
            if name == "word/footnotes.xml" {
                writer.write_all(fn_xml.as_bytes()).unwrap();
            } else {
                let mut buf = Vec::new();
                f.read_to_end(&mut buf).unwrap();
                writer.write_all(&buf).unwrap();
            }
        }
        writer.finish().unwrap();
    }
    let mut src = Document::from_bytes(patched).unwrap();
    let main = src.main_part().to_string();
    {
        let en_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:endnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml"
            xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"
            mc:Ignorable="w14">
  <w:endnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:endnote>
  <w:endnote w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:endnote>
  <w:endnote w:id="2">
    <w:p w14:paraId="23456789">
      <w:bookmarkStart w:id="8" w:name="EndBm"/>
      <w:r><w:t>Endnote text</w:t></w:r>
      <w:bookmarkEnd w:id="8"/>
    </w:p>
  </w:endnote>
</w:endnotes>"#;
        src.add_part(
            "word/endnotes.xml",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.endnotes+xml",
            en_xml.as_bytes().to_vec(),
        )
        .unwrap();
        src.add_relationship(
            &main,
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/endnotes",
            nebu_docx::Target::Part("word/endnotes.xml"),
        )
        .unwrap();
    }
    {
        let tree = src.xml(&main).unwrap();
        let body = tree
            .child(tree.root_element(), Some(ns::W), "body")
            .unwrap()
            .unwrap();
        let sect = tree.child(body, Some(ns::W), "sectPr").unwrap();
        let existing: Vec<_> = tree.children(body).unwrap().collect();
        for ch in existing {
            if Some(ch) != sect {
                tree.detach(ch).unwrap();
            }
        }
        let p = r#"<w:p><w:r><w:t>Body</w:t></w:r><w:r><w:footnoteReference w:id="2"/></w:r><w:r><w:endnoteReference w:id="2"/></w:r></w:p>"#;
        let nodes = tree.parse_fragment(p, &[("w", ns::W)]).unwrap();
        for n in nodes {
            if let Some(s) = sect {
                tree.insert_before(s, n).unwrap();
            } else {
                tree.append(body, n).unwrap();
            }
        }
    }
    assert_xsd_valid(&mut src, "note-inner source");

    let mut out = template();
    let content = Content {
        blocks: vec![
            Block::Keep { id: "#0".into() },
            Block::Keep { id: "#0".into() },
        ],
        table_styles: vec![],
    };
    write_to_document(&mut out, Some(&mut src), &content, &WriteOptions::default()).unwrap();
    assert_xsd_valid(&mut out, "note-inner repeated output");

    for (part, expected_para, expected_bm) in [
        ("word/footnotes.xml", "12345678", "NoteBm"),
        ("word/endnotes.xml", "23456789", "EndBm"),
    ] {
        let tree = out.xml(part).unwrap();
        let mut para_ids = Vec::new();
        let mut bm_ids = Vec::new();
        let mut bm_names = Vec::new();
        for n in tree.descendants(tree.root_element()).unwrap() {
            let Some(nm) = tree.name(n).unwrap() else {
                continue;
            };
            if nm.namespace == Some(ns::W)
                && nm.local == "p"
                && let Some(pid) = tree.attribute(n, Some(W14), "paraId").unwrap()
            {
                para_ids.push(pid.into_owned());
            }
            if nm.namespace == Some(ns::W) && nm.local == "bookmarkStart" {
                bm_ids.push(
                    tree.attribute(n, Some(ns::W), "id")
                        .unwrap()
                        .unwrap()
                        .into_owned(),
                );
                bm_names.push(
                    tree.attribute(n, Some(ns::W), "name")
                        .unwrap()
                        .unwrap()
                        .into_owned(),
                );
            }
        }
        let matching_paras: Vec<&String> =
            para_ids.iter().filter(|id| *id == expected_para).collect();
        assert_eq!(
            matching_paras.len(),
            1,
            "{part}: expected {expected_para} once (not duplicated): {para_ids:?}"
        );
        let unique_paras: std::collections::HashSet<&String> = para_ids.iter().collect();
        assert_eq!(
            unique_paras.len(),
            para_ids.len(),
            "{part}: duplicate paraIds found: {para_ids:?}"
        );
        assert_eq!(bm_ids.len(), 2, "{part}: bm_ids={bm_ids:?}");
        assert_ne!(bm_ids[0], bm_ids[1], "{part}: duplicate bookmark ID");
        assert_eq!(
            bm_names[0], expected_bm,
            "{part}: first bookmark name should stay stable"
        );
        assert_ne!(bm_names[0], bm_names[1], "{part}: duplicate bookmark name");
    }

    // Also verify the second footnote's split REF field was rewritten to NoteBm_keep1.
    let fn_out_xml = String::from_utf8(out.xml("word/footnotes.xml").unwrap().to_bytes()).unwrap();
    assert!(
        fn_out_xml.contains("REF NoteBm_keep1"),
        "second footnote split REF not rewritten: {fn_out_xml}"
    );
}

#[test]
fn r2_p1_4_imported_numbering_preserves_mc_ignorable_and_passes_xsd() {
    let base = template();
    let base_bytes = base.to_bytes().unwrap();
    let num_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
             xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml"
             xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"
             mc:Ignorable="w15">
  <w:abstractNum w:abstractNumId="55" w15:restartNumberingAfterBreak="1">
    <w:multiLevelType w:val="singleLevel"/>
    <w:lvl w:ilvl="0">
      <w:start w:val="1"/>
      <w:numFmt w:val="decimal"/>
      <w:lvlText w:val="%1."/>
      <w:lvlJc w:val="left"/>
    </w:lvl>
  </w:abstractNum>
  <w:num w:numId="55">
    <w:abstractNumId w:val="55"/>
  </w:num>
</w:numbering>"#;
    let mut patched = Vec::new();
    {
        use std::io::{Cursor, Read, Write};
        let mut reader = zip::ZipArchive::new(Cursor::new(&base_bytes)).unwrap();
        let mut writer = zip::ZipWriter::new(Cursor::new(&mut patched));
        for i in 0..reader.len() {
            let mut f = reader.by_index(i).unwrap();
            let name = f.name().unwrap().into_owned();
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            writer.start_file(&name, opts).unwrap();
            if name == "word/numbering.xml" {
                writer.write_all(num_xml.as_bytes()).unwrap();
            } else {
                let mut buf = Vec::new();
                f.read_to_end(&mut buf).unwrap();
                writer.write_all(&buf).unwrap();
            }
        }
        writer.finish().unwrap();
    }
    let mut src = Document::from_bytes(patched).unwrap();
    let main = src.main_part().to_string();
    {
        let tree = src.xml(&main).unwrap();
        let body = tree
            .child(tree.root_element(), Some(ns::W), "body")
            .unwrap()
            .unwrap();
        let sect = tree.child(body, Some(ns::W), "sectPr").unwrap();
        let existing: Vec<_> = tree.children(body).unwrap().collect();
        for ch in existing {
            if Some(ch) != sect {
                tree.detach(ch).unwrap();
            }
        }
        let p = r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="55"/></w:numPr></w:pPr><w:r><w:t>Numbered</w:t></w:r></w:p>"#;
        let nodes = tree.parse_fragment(p, &[("w", ns::W)]).unwrap();
        for n in nodes {
            if let Some(s) = sect {
                tree.insert_before(s, n).unwrap();
            } else {
                tree.append(body, n).unwrap();
            }
        }
    }
    assert_xsd_valid(&mut src, "number-ext source");

    let mut out = template();
    let content = Content {
        blocks: vec![Block::Keep { id: "#0".into() }],
        table_styles: vec![],
    };
    write_to_document(&mut out, Some(&mut src), &content, &WriteOptions::default()).unwrap();
    assert_xsd_valid(&mut out, "number-ext output");

    let out_num = String::from_utf8(out.xml("word/numbering.xml").unwrap().to_bytes()).unwrap();
    assert!(
        out_num.contains("Ignorable"),
        "missing mc:Ignorable: {out_num}"
    );
    assert!(
        out_num.contains("restartNumberingAfterBreak=\"1\""),
        "missing w15 attr: {out_num}"
    );
}

#[test]
fn r2_p1_5_numbered_paragraph_mark_revisions_join_list_items() {
    for (mark_tag, join_rev, split_rev) in [
        ("del", Revisions::Accepted, Revisions::Rejected),
        ("ins", Revisions::Rejected, Revisions::Accepted),
    ] {
        let mut doc = template();
        let main = doc.main_part().to_string();
        {
            let nt = doc.xml("word/numbering.xml").unwrap();
            let root = nt.root_element();
            let first_num = nt.child(root, Some(ns::W), "num").unwrap();
            let abs_frag = r#"<w:abstractNum w:abstractNumId="77">
    <w:multiLevelType w:val="singleLevel"/>
    <w:lvl w:ilvl="0">
      <w:start w:val="1"/>
      <w:numFmt w:val="decimal"/>
      <w:lvlText w:val="%1."/>
      <w:lvlJc w:val="left"/>
    </w:lvl>
  </w:abstractNum>"#;
            for n in nt.parse_fragment(abs_frag, &[("w", ns::W)]).unwrap() {
                if let Some(anchor) = first_num {
                    nt.insert_before(anchor, n).unwrap();
                } else {
                    nt.append(root, n).unwrap();
                }
            }
            let num_frag = r#"<w:num w:numId="77"><w:abstractNumId w:val="77"/></w:num>"#;
            for n in nt.parse_fragment(num_frag, &[("w", ns::W)]).unwrap() {
                nt.append(root, n).unwrap();
            }
        }
        {
            let tree = doc.xml(&main).unwrap();
            let body = tree
                .child(tree.root_element(), Some(ns::W), "body")
                .unwrap()
                .unwrap();
            let sect = tree.child(body, Some(ns::W), "sectPr").unwrap();
            let existing: Vec<_> = tree.children(body).unwrap().collect();
            for ch in existing {
                if Some(ch) != sect {
                    tree.detach(ch).unwrap();
                }
            }
            let frag = format!(
                r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="77"/></w:numPr><w:rPr><w:{mark_tag} w:id="1" w:author="Tester" w:date="2026-01-01T00:00:00Z"/></w:rPr></w:pPr><w:r><w:t>First</w:t></w:r></w:p><w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="77"/></w:numPr></w:pPr><w:r><w:t>Second</w:t></w:r></w:p>"#
            );
            let nodes = tree.parse_fragment(&frag, &[("w", ns::W)]).unwrap();
            for n in nodes {
                if let Some(s) = sect {
                    tree.insert_before(s, n).unwrap();
                } else {
                    tree.append(body, n).unwrap();
                }
            }
        }
        assert_xsd_valid(&mut doc, &format!("list-mark-{mark_tag}"));

        let joined = extract_content(
            &mut doc,
            &ExtractOptions {
                revisions: join_rev,
                ..ExtractOptions::default()
            },
        )
        .unwrap();
        assert_eq!(joined.blocks.len(), 1, "mark={mark_tag} joined={joined:?}");
        let Block::List(list) = &joined.blocks[0] else {
            panic!("expected list for {mark_tag}: {joined:?}");
        };
        assert!(list.ordered);
        assert_eq!(
            list.items.len(),
            1,
            "expected 1 merged item for {mark_tag}: {list:?}"
        );
        assert_eq!(list.items[0].content, vec![Inline::text("FirstSecond")]);

        for rev in [split_rev, Revisions::Current] {
            let split = extract_content(
                &mut doc,
                &ExtractOptions {
                    revisions: rev,
                    ..ExtractOptions::default()
                },
            )
            .unwrap();
            let Block::List(list) = &split.blocks[0] else {
                panic!("expected list");
            };
            assert_eq!(list.items.len(), 2, "expected 2 items under {rev:?}");
        }
    }
}

#[test]
fn r2_p1_6_inline_custom_xml_in_cell_triggers_table_keep() {
    let mut doc = template();
    let main = doc.main_part().to_string();
    {
        let tree = doc.xml(&main).unwrap();
        let body = tree
            .child(tree.root_element(), Some(ns::W), "body")
            .unwrap()
            .unwrap();
        let sect = tree.child(body, Some(ns::W), "sectPr").unwrap();
        let existing: Vec<_> = tree.children(body).unwrap().collect();
        for ch in existing {
            if Some(ch) != sect {
                tree.detach(ch).unwrap();
            }
        }
        let tbl = r#"<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="2400"/></w:tblGrid><w:tr><w:tc><w:p><w:customXml w:element="item"><w:r><w:t>inside</w:t></w:r></w:customXml></w:p></w:tc></w:tr></w:tbl>"#;
        let nodes = tree.parse_fragment(tbl, &[("w", ns::W)]).unwrap();
        for n in nodes {
            if let Some(s) = sect {
                tree.insert_before(s, n).unwrap();
            } else {
                tree.append(body, n).unwrap();
            }
        }
    }
    assert_xsd_valid(&mut doc, "inline-custom-xml cell source");

    let extracted = extract_content(&mut doc, &ExtractOptions::default()).unwrap();
    assert_eq!(
        extracted.blocks,
        vec![Block::Keep { id: "#0".into() }],
        "table with inline customXml in cell must be kept"
    );

    let mut out = template();
    write_to_document(
        &mut out,
        Some(&mut doc),
        &extracted,
        &WriteOptions::default(),
    )
    .unwrap();
    assert_xsd_valid(&mut out, "inline-custom-xml cell output");
    let out_main = out.main_part().to_string();
    let out_xml = String::from_utf8(out.xml(&out_main).unwrap().to_bytes()).unwrap();
    assert!(
        out_xml.contains("customXml"),
        "customXml lost on keep: {out_xml}"
    );
}

#[test]
fn r2_p2_7_unsupported_math_in_cell_triggers_table_keep() {
    const M_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";
    let mut doc = template();
    let main = doc.main_part().to_string();
    {
        let tree = doc.xml(&main).unwrap();
        let body = tree
            .child(tree.root_element(), Some(ns::W), "body")
            .unwrap()
            .unwrap();
        let sect = tree.child(body, Some(ns::W), "sectPr").unwrap();
        let existing: Vec<_> = tree.children(body).unwrap().collect();
        for ch in existing {
            if Some(ch) != sect {
                tree.detach(ch).unwrap();
            }
        }
        let tbl = r#"<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="2400"/></w:tblGrid><w:tr><w:tc><w:p><m:oMath><m:limLow><m:e><m:r><m:t>lim</m:t></m:r></m:e><m:lim><m:r><m:t>x→0</m:t></m:r></m:lim></m:limLow></m:oMath></w:p></w:tc></w:tr></w:tbl>"#;
        let nodes = tree
            .parse_fragment(tbl, &[("w", ns::W), ("m", M_NS)])
            .unwrap();
        for n in nodes {
            if let Some(s) = sect {
                tree.insert_before(s, n).unwrap();
            } else {
                tree.append(body, n).unwrap();
            }
        }
    }
    assert_xsd_valid(&mut doc, "unsupported-cell-math source");

    let extracted = extract_content(&mut doc, &ExtractOptions::default()).unwrap();
    assert_eq!(
        extracted.blocks,
        vec![Block::Keep { id: "#0".into() }],
        "table with unsupported m:limLow math must be kept"
    );
    let typ = to_typst(&extracted, None);
    assert!(
        typ.contains("#keep(\"#0\")"),
        "expected #keep in Typst: {typ}"
    );
    assert!(!typ.contains("[$$]"), "empty equation emitted: {typ}");
}

#[test]
fn r3_p1_1_forward_bookmark_refs_and_repeated_pairs() {
    let mut src = template();
    let main = src.main_part().to_string();
    {
        let tree = src.xml(&main).unwrap();
        let body = tree
            .child(tree.root_element(), Some(ns::W), "body")
            .unwrap()
            .unwrap();
        let sect = tree.child(body, Some(ns::W), "sectPr").unwrap();
        let existing: Vec<_> = tree.children(body).unwrap().collect();
        for ch in existing {
            if Some(ch) != sect {
                tree.detach(ch).unwrap();
            }
        }
        // Paragraph #0 forward-references bookmark `_Ref_sec-title` defined in #1.
        let xml = concat!(
            r#"<w:p><w:r><w:t xml:space="preserve">See </w:t></w:r>"#,
            r#"<w:fldSimple w:instr=" REF _Ref_sec-title "><w:r><w:t>Kept</w:t></w:r></w:fldSimple></w:p>"#,
            r#"<w:p><w:bookmarkStart w:id="10" w:name="_Ref_sec-title"/><w:r><w:t>Kept</w:t></w:r><w:bookmarkEnd w:id="10"/></w:p>"#
        );
        let nodes = tree
            .parse_fragment(
                xml,
                &[
                    ("w", ns::W),
                    ("xml", "http://www.w3.org/XML/1998/namespace"),
                ],
            )
            .unwrap();
        for n in nodes {
            if let Some(s) = sect {
                tree.insert_before(s, n).unwrap();
            } else {
                tree.append(body, n).unwrap();
            }
        }
    }
    assert_xsd_valid(&mut src, "r3 forward-ref source");

    // Single forward-reference pair with a colliding generated heading label `sec-title`.
    let content_single = Content {
        blocks: vec![
            Block::Heading {
                level: 1,
                content: vec![Inline::text("New heading")],
                label: Some("sec-title".into()),
            },
            Block::Keep { id: "#0".into() },
            Block::Keep { id: "#1".into() },
        ],
        table_styles: vec![],
    };
    let mut out_single = template();
    write_to_document(
        &mut out_single,
        Some(&mut src),
        &content_single,
        &WriteOptions::default(),
    )
    .unwrap();
    assert_xsd_valid(&mut out_single, "r3 forward-ref single output");
    let out_main = out_single.main_part().to_string();
    let out_xml = String::from_utf8(out_single.xml(&out_main).unwrap().to_bytes()).unwrap();
    assert!(
        out_xml.contains("REF _Ref_sec-title_keep1"),
        "forward REF was not remapped: {out_xml}"
    );
    let text = out_single.views().unwrap().text(&Default::default());
    assert!(
        text.contains("See Kept"),
        "forward REF resolved to wrong heading: {text:?}"
    );

    // Repeated forward-reference pairs `[#0, #1, #0, #1]`: first #0 targets `_keep1`,
    // second #0 targets `_keep2`.
    let content_rep = Content {
        blocks: vec![
            Block::Heading {
                level: 1,
                content: vec![Inline::text("New heading")],
                label: Some("sec-title".into()),
            },
            Block::Keep { id: "#0".into() },
            Block::Keep { id: "#1".into() },
            Block::Keep { id: "#0".into() },
            Block::Keep { id: "#1".into() },
        ],
        table_styles: vec![],
    };
    let mut out_rep = template();
    write_to_document(
        &mut out_rep,
        Some(&mut src),
        &content_rep,
        &WriteOptions::default(),
    )
    .unwrap();
    assert_xsd_valid(&mut out_rep, "r3 forward-ref repeated output");
    let rep_main = out_rep.main_part().to_string();
    let rep_xml = String::from_utf8(out_rep.xml(&rep_main).unwrap().to_bytes()).unwrap();
    assert!(
        rep_xml.contains("REF _Ref_sec-title_keep1")
            && rep_xml.contains("REF _Ref_sec-title_keep2"),
        "repeated forward REFs did not bind to distinct instances: {rep_xml}"
    );
}

#[test]
fn r3_p1_2_complex_field_spanning_kept_blocks() {
    let mut src = template();
    let main = src.main_part().to_string();
    {
        let tree = src.xml(&main).unwrap();
        let body = tree
            .child(tree.root_element(), Some(ns::W), "body")
            .unwrap()
            .unwrap();
        let sect = tree.child(body, Some(ns::W), "sectPr").unwrap();
        let existing: Vec<_> = tree.children(body).unwrap().collect();
        for ch in existing {
            if Some(ch) != sect {
                tree.detach(ch).unwrap();
            }
        }
        // #0 defines `_Ref_sec-title`; #1 opens a complex field with ` REF _Ref_sec-`,
        // and #2 continues `title `, separates, holds the result, and closes `end`.
        let xml = concat!(
            r#"<w:p><w:bookmarkStart w:id="10" w:name="_Ref_sec-title"/><w:r><w:t>Kept</w:t></w:r><w:bookmarkEnd w:id="10"/></w:p>"#,
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> REF _Ref_sec-</w:instrText></w:r></w:p>"#,
            r#"<w:p><w:r><w:instrText xml:space="preserve">title </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>stale</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#
        );
        let nodes = tree
            .parse_fragment(
                xml,
                &[
                    ("w", ns::W),
                    ("xml", "http://www.w3.org/XML/1998/namespace"),
                ],
            )
            .unwrap();
        for n in nodes {
            if let Some(s) = sect {
                tree.insert_before(s, n).unwrap();
            } else {
                tree.append(body, n).unwrap();
            }
        }
    }
    assert_xsd_valid(&mut src, "r3 cross-block field source");

    let content = Content {
        blocks: vec![
            Block::Heading {
                level: 1,
                content: vec![Inline::text("New heading")],
                label: Some("sec-title".into()),
            },
            Block::Keep { id: "#0".into() },
            Block::Keep { id: "#1".into() },
            Block::Keep { id: "#2".into() },
        ],
        table_styles: vec![],
    };
    let mut out = template();
    write_to_document(&mut out, Some(&mut src), &content, &WriteOptions::default()).unwrap();
    assert_xsd_valid(&mut out, "r3 cross-block field output");
    let out_main = out.main_part().to_string();
    let out_xml = String::from_utf8(out.xml(&out_main).unwrap().to_bytes()).unwrap();
    assert!(
        out_xml.contains("REF _Ref_sec-title_keep1"),
        "cross-block complex field was not remapped: {out_xml}"
    );
    let text = out.views().unwrap().text(&Default::default());
    assert!(
        !text.contains("New heading\nKept\nNew heading") && text.matches("Kept").count() >= 2,
        "cross-block REF resolved to wrong heading: {text:?}"
    );
}
