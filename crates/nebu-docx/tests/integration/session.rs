//! EditSession tests: byte-equal output vs batch insertion (with forward
//! and backward captions and cross-references), undo rollback on failure,
//! and lazy field updates on save or read.

use crate::support;

use nebu_docx::content::{Block, Cell, Inline, List, ListItem, Row, Table, TableStyleDef};
use nebu_docx::{
    Document, EditSession, Error, Limits, Place, TableStyle, TextOptions, Track, WriteOptions,
};

fn valid(bytes: &[u8]) {
    let e = support::xsd::validate_docx(bytes);
    assert!(e.is_empty(), "\n{}", e.join("\n"));
}

fn para(inlines: Vec<Inline>) -> Block {
    Block::Paragraph {
        style: None,
        align: None,
        content: inlines,
    }
}

fn simple_table(caption: &str, label: &str, style: Option<&str>) -> Block {
    Block::Table(Table {
        rows: vec![
            Row {
                cells: vec![
                    Cell::new(vec![para(vec![Inline::text("Site")])]),
                    Cell::new(vec![para(vec![Inline::text("Count")])]),
                ],
            },
            Row {
                cells: vec![
                    Cell::new(vec![para(vec![Inline::text("North")])]),
                    Cell::new(vec![para(vec![Inline::text("12")])]),
                ],
            },
        ],
        header_rows: 1,
        first_column: false,
        style: style.map(str::to_string),
        widths: None,
        caption: Some(vec![Inline::text(caption)]),
        label: Some(label.to_string()),
    })
}

#[test]
fn session_matches_batch_byte_for_byte_with_captions_and_references() {
    let style = TableStyleDef {
        name: "Session Table".into(),
        ..TableStyleDef::default()
    };
    let mut opts = WriteOptions::default();
    opts.table_styles.push(style);

    // Content with headings, lists, captioned tables, and backward references
    // appended in sequence.
    let blocks: Vec<Block> = vec![
        Block::Heading {
            level: 1,
            content: vec![Inline::text("First section")],
            label: Some("sec-one".into()),
        },
        simple_table("First sites", "tab-one", Some("Session Table")),
        para(vec![
            Inline::text("See "),
            Inline::Reference {
                label: "tab-one".into(),
            },
            Inline::text(" in "),
            Inline::Reference {
                label: "sec-one".into(),
            },
            Inline::text("."),
        ]),
        Block::List(List {
            ordered: true,
            items: vec![
                ListItem {
                    content: vec![Inline::text("Item A")],
                    list: None,
                    extra_lists: vec![],
                },
                ListItem {
                    content: vec![Inline::text("Item B")],
                    list: None,
                    extra_lists: vec![],
                },
            ],
        }),
        simple_table("Second sites", "tab-two", Some("Session Table")),
        para(vec![
            Inline::text("Compare "),
            Inline::Reference {
                label: "tab-one".into(),
            },
            Inline::text(" and "),
            Inline::Reference {
                label: "tab-two".into(),
            },
            Inline::text("."),
        ]),
    ];

    // 1. Batch insertion into one Document.
    let mut batch_doc = Document::from_bytes(support::sample()).unwrap();
    batch_doc.insert(Place::End, &blocks, &opts).unwrap();
    let batch_bytes = batch_doc.to_bytes().unwrap();

    // 2. Repeated single-block insertions in one EditSession.
    let mut session = EditSession::from_bytes(support::sample()).unwrap();
    for b in &blocks {
        session
            .insert(Place::End, std::slice::from_ref(b), &opts)
            .unwrap();
    }
    assert!(session.has_pending_fields());
    let session_bytes = session.to_bytes().unwrap();
    assert!(!session.has_pending_fields());

    assert_eq!(
        session_bytes, batch_bytes,
        "EditSession repeated insertions must be byte-equal to batch insert_all"
    );
    valid(&session_bytes);

    // 3. Forward cross-reference: insert a table, then insert a reference
    //    and an earlier table BEFORE it in document order. Compare with a
    //    single batch insert_all using the same places on a fresh document.
    let mut s = EditSession::from_bytes(support::sample()).unwrap();
    let t_second = simple_table("Later sites", "tab-later", None);
    let ins_later = s
        .insert(
            Place::End,
            std::slice::from_ref(&t_second),
            &WriteOptions::default(),
        )
        .unwrap();
    let later_caption = ins_later.nodes[0][0];

    let fwd_ref = para(vec![
        Inline::text("Forward reference: "),
        Inline::Reference {
            label: "tab-later".into(),
        },
        Inline::text("."),
    ]);
    let t_first = simple_table("Earlier sites", "tab-earlier", None);

    // Session: two separate calls before `later_caption`.
    s.insert(
        Place::Before(later_caption),
        std::slice::from_ref(&fwd_ref),
        &WriteOptions::default(),
    )
    .unwrap();
    s.insert(
        Place::Before(later_caption),
        std::slice::from_ref(&t_first),
        &WriteOptions::default(),
    )
    .unwrap();
    assert!(s.has_pending_fields());
    let text = s.views().unwrap().text(&TextOptions::default());
    assert!(!s.has_pending_fields());
    assert!(text.contains("Forward reference: Table 2."), "{text}");
    assert!(text.contains("Table 1: Earlier sites"), "{text}");
    assert!(text.contains("Table 2: Later sites"), "{text}");
    let fwd_session_bytes = s.to_bytes().unwrap();
    valid(&fwd_session_bytes);

    // Batch: same initial table, then one insert_all for [fwd_ref, t_first] before `later_caption`.
    let mut bdoc = Document::from_bytes(support::sample()).unwrap();
    let b_ins = bdoc
        .insert(
            Place::End,
            std::slice::from_ref(&t_second),
            &WriteOptions::default(),
        )
        .unwrap();
    let b_cap = b_ins.nodes[0][0];
    bdoc.insert(
        Place::Before(b_cap),
        &[fwd_ref, t_first],
        &WriteOptions::default(),
    )
    .unwrap();
    let fwd_batch_bytes = bdoc.to_bytes().unwrap();
    assert_eq!(fwd_session_bytes, fwd_batch_bytes);
}

#[test]
fn failed_session_call_rolls_back_via_undo_record() {
    let mut session = EditSession::from_bytes(support::sample()).unwrap();
    let opts = WriteOptions::default();

    session
        .insert(
            Place::End,
            &[simple_table("Initial", "tab-init", None)],
            &opts,
        )
        .unwrap();
    let before = session.to_bytes().unwrap();

    // 1. Unknown reference label fails and leaves document untouched.
    let bad_ref = para(vec![Inline::Reference {
        label: "does-not-exist".into(),
    }]);
    assert!(session.insert(Place::End, &[bad_ref], &opts).is_err());
    assert_eq!(session.to_bytes().unwrap(), before);

    // 2. Duplicate label fails and leaves document untouched.
    let dup = simple_table("Duplicate", "tab-init", None);
    assert!(session.insert(Place::End, &[dup], &opts).is_err());
    assert_eq!(session.to_bytes().unwrap(), before);

    // 3. Mid-call failure after adding a new table style rolls back styles.xml too.
    let mut style_opts = WriteOptions::default();
    style_opts.table_styles.push(TableStyleDef {
        name: "Rolled Back Style".into(),
        ..TableStyleDef::default()
    });
    let good_table = simple_table("Will roll back", "tab-rb", Some("Rolled Back Style"));
    let bad_para = para(vec![Inline::Reference {
        label: "missing-after-table".into(),
    }]);
    assert!(
        session
            .insert(Place::End, &[good_table, bad_para], &style_opts)
            .is_err()
    );
    assert_eq!(session.to_bytes().unwrap(), before);

    // The rolled-back label and style name are free to use in a later valid call.
    let after_ok = simple_table("After rollback", "tab-rb", Some("Rolled Back Style"));
    session
        .insert(Place::End, &[after_ok], &style_opts)
        .unwrap();
    let final_bytes = session.to_bytes().unwrap();
    valid(&final_bytes);
    let text = session.views().unwrap().text(&TextOptions::default());
    assert!(text.contains("Table 1: Initial"), "{text}");
    assert!(text.contains("Table 2: After rollback"), "{text}");
}

#[test]
fn session_ensure_table_style_and_document_mut_resync() {
    let mut session = EditSession::from_bytes(support::sample()).unwrap();
    let id = session
        .ensure_table_style(&TableStyle::Defined(Box::new(TableStyleDef {
            name: "Custom Grid".into(),
            ..TableStyleDef::default()
        })))
        .unwrap();
    assert!(!id.is_empty());

    // Mutate outside the session via document_mut(), then continue inserting.
    let doc = session.document_mut().unwrap();
    let _ = doc.views().unwrap();

    session
        .insert(
            Place::End,
            &[para(vec![Inline::text("After external access.")])],
            &WriteOptions::default(),
        )
        .unwrap();
    let bytes = session.to_bytes().unwrap();
    valid(&bytes);
}

fn minimal_doc(body_xml: &str) -> Vec<u8> {
    let doc_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
         <w:body>{body_xml}<w:sectPr/></w:body></w:document>"
    );
    support::sample_with(&[("word/document.xml", Some(doc_xml.into_bytes()))])
}

#[test]
fn insert_rolls_back_when_field_flush_hits_xml_node_limit() {
    let ct = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">",
        "<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>",
        "<Default Extension=\"xml\" ContentType=\"application/xml\"/>",
        "<Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>",
        "</Types>",
    );
    let rels = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
        "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>",
        "</Relationships>",
    );
    let doc_xml = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">",
        "<w:body>",
        "<w:p><w:r><w:t>First</w:t></w:r></w:p>",
        "<w:p><w:fldSimple w:instr=\" SEQ Table \"><w:r><w:t>99</w:t></w:r></w:fldSimple></w:p>",
        "<w:sectPr/>",
        "</w:body></w:document>",
    );
    let bytes = support::zip(
        &[
            ("[Content_Types].xml", ct.as_bytes()),
            ("_rels/.rels", rels.as_bytes()),
            ("word/document.xml", doc_xml.as_bytes()),
        ],
        false,
    );
    let limits = Limits {
        max_xml_nodes: 16,
        ..Limits::default()
    };
    let mut doc = Document::from_bytes_with_limits(bytes, limits).unwrap();
    let first = doc.views().unwrap().blocks()[0].node;
    let before = doc.to_bytes().unwrap();

    let err = doc
        .insert(
            Place::After(first),
            &[para(vec![Inline::text("Inserted")])],
            &WriteOptions::default(),
        )
        .unwrap_err();
    assert!(
        matches!(
            err,
            Error::Limit {
                field: "max_xml_nodes",
                limit: 16,
                ..
            }
        ),
        "expected max_xml_nodes limit error, got {err:?}"
    );
    assert_eq!(
        doc.to_bytes().unwrap(),
        before,
        "failed field flush must roll back the insertion"
    );
}

#[test]
fn inline_raw_field_updates_on_views_and_save() {
    let bytes = minimal_doc("<w:p><w:r><w:t>Plain</w:t></w:r></w:p>");
    let raw_seq = para(vec![Inline::Raw {
        xml: "<w:fldSimple w:instr=\" SEQ Table \"><w:r><w:t>99</w:t></w:r></w:fldSimple>".into(),
    }]);
    let opts = WriteOptions::default();

    // EditSession: dirty flag rolls back on error, and updates 99 -> 1 on views and save.
    let mut session = EditSession::from_bytes(bytes.clone()).unwrap();
    let bad = para(vec![Inline::Reference {
        label: "missing".into(),
    }]);
    assert!(
        session
            .insert(Place::End, &[raw_seq.clone(), bad], &opts)
            .is_err()
    );
    assert!(!session.has_pending_fields());

    session
        .insert(Place::End, std::slice::from_ref(&raw_seq), &opts)
        .unwrap();
    assert!(session.has_pending_fields());
    let text = session.views().unwrap().text(&TextOptions::default());
    assert!(!session.has_pending_fields());
    assert!(text.contains('1') && !text.contains("99"), "{text}");

    let tmp = tempfile::NamedTempFile::new().unwrap();
    session.save(tmp.path()).unwrap();
    let saved = std::fs::read(tmp.path()).unwrap();
    let saved_doc = Document::from_bytes(saved).unwrap();
    let mut saved_doc = saved_doc;
    let saved_text = saved_doc.views().unwrap().text(&TextOptions::default());
    assert!(
        saved_text.contains('1') && !saved_text.contains("99"),
        "{saved_text}"
    );

    // Single-call Document::insert also updates 99 -> 1.
    let mut doc = Document::from_bytes(bytes).unwrap();
    doc.insert(Place::End, &[raw_seq], &opts).unwrap();
    let doc_text = doc.views().unwrap().text(&TextOptions::default());
    assert!(
        doc_text.contains('1') && !doc_text.contains("99"),
        "{doc_text}"
    );
}

#[test]
fn deleted_or_replaced_label_can_be_reused_and_restored_on_rollback() {
    let mut session = EditSession::from_bytes(support::sample()).unwrap();
    let opts = WriteOptions::default();

    let heading = |text: &str| Block::Heading {
        level: 1,
        content: vec![Inline::text(text)],
        label: Some("reuse".into()),
    };

    // Insert, delete with empty Replace, and reuse the label.
    let ins = session
        .insert(Place::End, &[heading("First")], &opts)
        .unwrap();
    let first_node = ins.nodes[0][0];
    session
        .insert(Place::Replace(first_node), &[], &opts)
        .unwrap();
    let ins2 = session
        .insert(Place::End, &[heading("Second")], &opts)
        .unwrap();
    let second_node = ins2.nodes[0][0];

    // Replace the labeled heading with another block using the same label in one call.
    let ins3 = session
        .insert(Place::Replace(second_node), &[heading("Third")], &opts)
        .unwrap();
    let third_node = ins3.nodes[0][0];

    // Failed replacement rolls back the removed label so it stays reserved.
    let bad = para(vec![Inline::Reference {
        label: "missing".into(),
    }]);
    assert!(
        session
            .insert(Place::Replace(third_node), &[bad], &opts)
            .is_err()
    );
    assert!(
        session
            .insert(Place::End, &[heading("Duplicate after rollback")], &opts)
            .is_err()
    );

    // Tracked replacement keeps the deleted block and its bookmark, so the label stays reserved.
    let tracked = WriteOptions {
        track: Some(Track::now("Author")),
        ..WriteOptions::default()
    };
    session
        .insert(
            Place::Replace(third_node),
            &[para(vec![Inline::text("Tracked replacement")])],
            &tracked,
        )
        .unwrap();
    assert!(
        session
            .insert(Place::End, &[heading("After tracked delete")], &opts)
            .is_err()
    );

    let out = session.to_bytes().unwrap();
    valid(&out);
}

#[test]
fn session_allocates_unique_rids_across_image_and_styles_creation_with_rollback() {
    let ct = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">",
        "<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>",
        "<Default Extension=\"xml\" ContentType=\"application/xml\"/>",
        "<Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>",
        "</Types>",
    );
    let rels = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
        "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>",
        "</Relationships>",
    );
    let doc_xml = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">",
        "<w:body>",
        "<w:p><w:r><w:t>Start.</w:t></w:r></w:p>",
        "<w:sectPr><w:pgSz w:w=\"11906\" w:h=\"16838\"/><w:pgMar w:top=\"1440\" w:right=\"1440\" w:bottom=\"1440\" w:left=\"1440\" w:header=\"720\" w:footer=\"720\" w:gutter=\"0\"/></w:sectPr>",
        "</w:body></w:document>",
    );
    let bytes = support::zip(
        &[
            ("[Content_Types].xml", ct.as_bytes()),
            ("_rels/.rels", rels.as_bytes()),
            ("word/document.xml", doc_xml.as_bytes()),
        ],
        false,
    );

    let img_a = Block::Image {
        image: nebu_docx::content::Image::new(support::png(40, 30)),
    };
    let img_b = Block::Image {
        image: nebu_docx::content::Image::new(support::png(60, 20)),
    };
    let heading = Block::Heading {
        level: 1,
        content: vec![Inline::text("Added heading")],
        label: None,
    };

    let mut session = EditSession::from_bytes(bytes).unwrap();
    // 1. Insert image A: initializes the session relationship cache with next id rId2.
    session
        .insert(Place::End, &[img_a], &WriteOptions::default())
        .unwrap();
    let after_a = session.to_bytes().unwrap();

    // 2. A failing call that creates styles.xml and adds image B must roll back cleanly,
    //    leaving both the document bytes and the relationship allocator unchanged.
    let bad_para = para(vec![Inline::Reference {
        label: "missing-label".into(),
    }]);
    assert!(
        session
            .insert(
                Place::End,
                &[heading.clone(), img_b.clone(), bad_para],
                &WriteOptions::default(),
            )
            .is_err()
    );
    assert_eq!(session.to_bytes().unwrap(), after_a);

    // 3. Second valid insertion: heading (creates styles.xml) + distinct image B.
    session
        .insert(Place::End, &[heading, img_b], &WriteOptions::default())
        .unwrap();
    let out = session.to_bytes().unwrap();
    valid(&out);

    let mut reopened = Document::from_bytes(out).unwrap();
    let doc_rels = reopened.relationships("word/document.xml").unwrap();
    let mut seen = std::collections::HashSet::new();
    for r in &doc_rels {
        assert!(
            seen.insert(r.id.clone()),
            "duplicate rId {} in {:?}",
            r.id,
            doc_rels
        );
    }
    assert!(
        doc_rels.iter().any(|r| r.kind.ends_with("/styles")),
        "expected styles relationship in {doc_rels:?}"
    );
    assert_eq!(
        doc_rels
            .iter()
            .filter(|r| r.kind.ends_with("/image"))
            .count(),
        2,
        "expected two distinct image relationships in {doc_rels:?}"
    );
    assert_eq!(reopened.views().unwrap().images().len(), 2);
}
