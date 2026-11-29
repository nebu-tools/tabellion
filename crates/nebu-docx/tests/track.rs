//! Tracked insertion and replacement of blocks, and settling them both
//! ways: every kind of block goes in as a revision by a named author and
//! date, a replaced block stays as a tracked deletion, and accepting or
//! rejecting leaves a valid document without revisions whose text is the
//! one the revisions promised.

mod support;

use std::path::Path;

use nebu_docx::revise::settle;
use nebu_docx::{Content, Document, Locator, Place, Revisions, TextOptions, Track, WriteOptions};

fn samples() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples")
}

fn survey() -> Content {
    Content::from_json(&std::fs::read(samples().join("survey.json")).unwrap()).unwrap()
}

fn valid(bytes: &[u8]) {
    let e = support::xsd::validate_docx(bytes);
    assert!(e.is_empty(), "\n{}", e.join("\n"));
}

fn track() -> Track {
    Track {
        author: "Wren Ashby".into(),
        date: "2026-06-30T09:00:00Z".into(),
    }
}

fn text(doc: &mut Document, revisions: Revisions) -> String {
    doc.views().unwrap().text(&TextOptions {
        revisions,
        ..TextOptions::default()
    })
}

fn opts(c: &Content) -> WriteOptions {
    WriteOptions {
        track: Some(track()),
        ..WriteOptions::for_content(c, Some(samples()))
    }
}

/// Writes the survey at a place, tracked, and checks both settlements.
fn check(place: impl Fn(&mut Document) -> Place) {
    let c = survey();
    let mut doc = Document::from_bytes(support::sample()).unwrap();
    let before = text(&mut doc, Revisions::Accepted);
    let at = place(&mut doc);
    doc.insert(at, &c.blocks, &opts(&c)).unwrap();
    let bytes = doc.to_bytes().unwrap();
    valid(&bytes);
    let accepted = text(&mut doc, Revisions::Accepted);
    let rejected = text(&mut doc, Revisions::Rejected);
    assert_eq!(rejected, before, "rejecting gives the document back");
    assert_ne!(accepted, before);
    let revisions = doc.views().unwrap().revisions().to_vec();
    assert!(!revisions.is_empty());
    for r in &revisions {
        assert_eq!(r.author, "Wren Ashby", "{r:?}");
        assert_eq!(r.date.as_deref(), Some("2026-06-30T09:00:00Z"), "{r:?}");
    }
    for (accept, want) in [(true, &accepted), (false, &rejected)] {
        let mut settled = Document::from_bytes(bytes.clone()).unwrap();
        assert!(settle(&mut settled, accept, Some("Wren Ashby")).unwrap() > 0);
        let out = settled.to_bytes().unwrap();
        valid(&out);
        let mut again = Document::from_bytes(out).unwrap();
        assert!(
            again.views().unwrap().revisions().is_empty(),
            "accept {accept}: {:?}",
            again.views().unwrap().revisions()
        );
        assert_eq!(
            &text(&mut again, Revisions::Accepted),
            want,
            "accept {accept}"
        );
    }
}

#[test]
fn tracks_every_kind_of_block_at_the_end() {
    check(|_| Place::End);
}

#[test]
fn tracks_a_replaced_block_as_a_deletion() {
    check(|doc| {
        let l: Locator = "text:The summary goes here.".parse().unwrap();
        Place::Replace(doc.views().unwrap().locate(&l).unwrap().node)
    });
    check(|doc| {
        let l: Locator = "placeholder:results".parse().unwrap();
        Place::Replace(doc.views().unwrap().locate(&l).unwrap().node)
    });
}

#[test]
fn tracks_a_replaced_table_row_by_row() {
    let c = survey();
    let mut doc = Document::from_bytes(support::sample()).unwrap();
    doc.insert(
        Place::End,
        &c.blocks,
        &WriteOptions::for_content(&c, Some(samples())),
    )
    .unwrap();
    let before = text(&mut doc, Revisions::Accepted);
    let table = doc
        .views()
        .unwrap()
        .blocks()
        .iter()
        .find(|b| b.kind == nebu_docx::BlockKind::Table)
        .unwrap()
        .node;
    let new = Content::from_json(
        br#"[{"type": "paragraph", "content": [{"type": "text", "text": "No table this year."}]}]"#,
    )
    .unwrap();
    doc.insert(Place::Replace(table), &new.blocks, &opts(&new))
        .unwrap();
    let bytes = doc.to_bytes().unwrap();
    valid(&bytes);
    assert_eq!(text(&mut doc, Revisions::Rejected), before);
    let accepted = text(&mut doc, Revisions::Accepted);
    assert!(accepted.contains("No table this year."));
    assert!(!accepted.contains("North\t12"), "{accepted}");
    let mut settled = Document::from_bytes(bytes).unwrap();
    settle(&mut settled, true, None).unwrap();
    valid(&settled.to_bytes().unwrap());
    assert_eq!(text(&mut settled, Revisions::Accepted), accepted);
    assert!(settled.views().unwrap().tables().is_empty());
}

#[test]
fn settles_only_the_named_author() {
    let c = survey();
    let mut doc = Document::from_bytes(support::sample()).unwrap();
    doc.insert(Place::End, &c.blocks, &opts(&c)).unwrap();
    assert_eq!(settle(&mut doc, false, Some("Pip Tanager")).unwrap(), 0);
    assert!(!doc.views().unwrap().revisions().is_empty());
}

#[test]
fn tracks_equations_and_settles_them() {
    let math = r#"<m:oMath><m:sSup><m:e><m:r><m:t>x</m:t></m:r></m:e><m:sup><m:r><m:t>2</m:t></m:r></m:sup></m:sSup></m:oMath>"#;
    let json = serde_json::json!([
        {"type": "equation", "math": {"omml": math}, "label": "eq-x"},
        {"type": "equation", "math": {"omml": math}},
        {"type": "paragraph", "content": [
            {"type": "text", "text": "So "},
            {"type": "math", "math": {"omml": math}},
            {"type": "text", "text": " holds, by "},
            {"type": "reference", "label": "eq-x"}
        ]}
    ]);
    let c = Content::from_json(json.to_string().as_bytes()).unwrap();
    let mut doc = Document::from_bytes(support::sample()).unwrap();
    let before = text(&mut doc, Revisions::Accepted);
    doc.insert(Place::End, &c.blocks, &opts(&c)).unwrap();
    let bytes = doc.to_bytes().unwrap();
    valid(&bytes);
    let accepted = text(&mut doc, Revisions::Accepted);
    assert_eq!(text(&mut doc, Revisions::Rejected), before);
    assert!(accepted.contains("So x2 holds"), "{accepted}");
    for (accept, want) in [(true, &accepted), (false, &before)] {
        let mut settled = Document::from_bytes(bytes.clone()).unwrap();
        settle(&mut settled, accept, None).unwrap();
        let out = settled.to_bytes().unwrap();
        valid(&out);
        let mut again = Document::from_bytes(out).unwrap();
        assert!(
            again.views().unwrap().revisions().is_empty(),
            "accept {accept}"
        );
        assert_eq!(
            &text(&mut again, Revisions::Accepted),
            want,
            "accept {accept}"
        );
    }
}
