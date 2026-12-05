//! The replacement budget, guarded in release: one tracked
//! replacement under twice the 20 ms budget on the 300-chapter
//! document, and a full sweep that proves the per-story seed walk
//! holds. Run with `cargo test --release -p nebu-docx --test perf --
//! --ignored`; in debug builds the same operations cost several times
//! more, so the suite stays ignored there.

mod support;

use nebu_docx::content::{Block, Cell, Inline, Row, Table};
use nebu_docx::{Document, EditSession, Place, Track, WriteOptions};

#[test]
#[ignore]
fn tracked_replace_meets_its_budget() {
    let bytes = support::large::generate(&support::sample(), 300).unwrap();
    let rev = Track {
        author: "Bench".into(),
        date: "2026-11-20T12:00:00Z".into(),
    };
    // One single-paragraph replacement: the budget item.
    let mut doc = Document::from_bytes(bytes.clone()).unwrap();
    let views = doc.views().unwrap();
    let para = views
        .paragraphs()
        .iter()
        .find(|p| p.text.contains("habitat"))
        .expect("a match")
        .node;
    let tick = std::time::Instant::now();
    let n = nebu_docx::revise::replace_in_paragraph(&mut doc, para, "habitat", "range", Some(&rev))
        .unwrap();
    assert!(n > 0, "the fixture lost its match");
    let single = tick.elapsed();
    // The whole sweep over every story.
    let mut doc = Document::from_bytes(bytes).unwrap();
    let views = doc.views().unwrap();
    let paras: Vec<_> = views.paragraphs().iter().map(|p| p.node).collect();
    let tick = std::time::Instant::now();
    let report =
        nebu_docx::revise::replace_all(&mut doc, &paras, "habitat", "range", Some(&rev)).unwrap();
    let sweep = tick.elapsed();
    let replaced: usize = report.replaced.iter().map(|(_, n)| n).sum();
    println!("single {single:?}, sweep {sweep:?}, replaced {replaced}");
    assert!(report.refused.is_empty(), "{report:?}");
    assert!(
        single <= std::time::Duration::from_millis(40),
        "single tracked replacement over budget: {single:?}"
    );
    // Generous on absolute time — hardware varies — but tight enough to
    // catch a lost hoisting: an un-hoisted sweep costs minutes here.
    assert!(
        sweep <= std::time::Duration::from_secs(30),
        "sweep over budget: {sweep:?}"
    );
}

#[test]
#[ignore]
fn session_500_tables_20x6_meets_budget() {
    let sample = support::sample();
    let opts = WriteOptions::default();
    let make_table = |i: usize| {
        let mut rows = Vec::with_capacity(21);
        rows.push(Row {
            cells: (0..6)
                .map(|c| {
                    Cell::new(vec![Block::Paragraph {
                        style: None,
                        align: None,
                        content: vec![Inline::text(&format!("Col {c}"))],
                    }])
                })
                .collect(),
        });
        for r in 0..20 {
            rows.push(Row {
                cells: (0..6)
                    .map(|c| {
                        Cell::new(vec![Block::Paragraph {
                            style: None,
                            align: None,
                            content: vec![Inline::text(&format!("{i}.{r}.{c}"))],
                        }])
                    })
                    .collect(),
            });
        }
        Block::Table(Table {
            rows,
            header_rows: 1,
            first_column: false,
            style: None,
            widths: None,
            caption: Some(vec![Inline::text(&format!("Table {i}"))]),
            label: Some(format!("tab-{i}")),
        })
    };
    let tables: Vec<Block> = (0..500).map(make_table).collect();
    let tick = std::time::Instant::now();
    let mut session = EditSession::from_bytes(sample).unwrap();
    for t in &tables {
        session
            .insert(Place::End, std::slice::from_ref(t), &opts)
            .unwrap();
    }
    let after_insert = tick.elapsed();
    let bytes = session.to_bytes().unwrap();
    let total = tick.elapsed();
    println!(
        "500 x 20x6 captioned tables: insert {after_insert:?}, total+save {total:?}, bytes {}",
        bytes.len()
    );
    assert!(
        total <= std::time::Duration::from_secs(6),
        "500 20x6 tables over 2x 3s budget: {total:?}"
    );
}

#[test]
#[ignore]
fn session_5000_paragraphs_meets_budget() {
    let sample = support::sample();
    let opts = WriteOptions::default();
    let p = Block::Paragraph {
        style: None,
        align: None,
        content: vec![Inline::text("A single paragraph of plain text.")],
    };
    let tick = std::time::Instant::now();
    let mut session = EditSession::from_bytes(sample).unwrap();
    for _ in 0..5_000 {
        session
            .insert(Place::End, std::slice::from_ref(&p), &opts)
            .unwrap();
    }
    let after_insert = tick.elapsed();
    let bytes = session.to_bytes().unwrap();
    let total = tick.elapsed();
    println!(
        "5,000 paragraphs: insert {after_insert:?}, total+save {total:?}, bytes {}",
        bytes.len()
    );
    assert!(
        total <= std::time::Duration::from_secs(4),
        "5,000 paragraphs over 2x 2s budget: {total:?}"
    );
}
