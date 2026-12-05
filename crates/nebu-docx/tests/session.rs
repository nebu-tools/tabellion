//! EditSession tests: byte-equal output vs batch insertion (with forward
//! and backward captions and cross-references), undo rollback on failure,
//! and lazy field updates on save or read.

mod support;

use nebu_docx::content::{Block, Cell, Inline, List, ListItem, Row, Table, TableStyleDef};
use nebu_docx::{Document, EditSession, Place, TableStyle, TextOptions, WriteOptions};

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
                },
                ListItem {
                    content: vec![Inline::text("Item B")],
                    list: None,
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
