//! Tracked insertion and replacement of blocks, and settling them both
//! ways: every kind of block goes in as a revision by a named author and
//! date, a replaced block stays as a tracked deletion, and accepting or
//! rejecting leaves a valid document without revisions whose text is the
//! one the revisions promised.

use crate::support;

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

/// What a document's revisions are, as (author, kind) pairs.
fn authors(doc: &mut Document) -> Vec<(String, String)> {
    doc.views()
        .unwrap()
        .revisions()
        .iter()
        .map(|r| (r.author.clone(), format!("{:?}", r.kind)))
        .collect()
}

#[test]
fn settles_every_mark_of_a_replaced_insertion_by_another_author() {
    let original = support::lark_inserted_summary();
    let mut doc = Document::from_bytes(original.clone()).unwrap();
    let accepted_original = text(&mut doc, Revisions::Accepted);
    let rejected_original = text(&mut doc, Revisions::Rejected);
    assert!(accepted_original.contains("The summary goes here."));
    assert!(!rejected_original.contains("The summary goes here."));
    let new = Content::from_json(
        br#"[{"type": "paragraph", "content": [{"type": "text", "text": "A new summary."}]}]"#,
    )
    .unwrap();
    let l: Locator = "bookmark:summary".parse().unwrap();
    let at = Place::Replace(doc.views().unwrap().locate(&l).unwrap().node);
    let tanager = Track {
        author: "P. Tanager".into(),
        date: "2026-06-30T09:00:00Z".into(),
    };
    let o = WriteOptions {
        track: Some(tanager),
        ..WriteOptions::for_content(&new, None)
    };
    doc.insert(at, &new.blocks, &o).unwrap();
    let bytes = doc.to_bytes().unwrap();
    valid(&bytes);
    let accepted = text(&mut doc, Revisions::Accepted);
    assert!(accepted.contains("A new summary.") && !accepted.contains("The summary goes"));
    // P. Tanager's deletion of A. Lark's text stands inside the insertion.
    let xml = String::from_utf8(support::entry(&bytes, "word/document.xml")).unwrap();
    assert!(
        xml.contains(r#"w:author="A. Lark" w:date="2026-06-01T09:00:00Z"><w:del "#),
        "{xml}"
    );
    let settled = |accept: bool, author: Option<&str>| {
        let mut d = Document::from_bytes(bytes.clone()).unwrap();
        settle(&mut d, accept, author).unwrap();
        let out = d.to_bytes().unwrap();
        valid(&out);
        Document::from_bytes(out).unwrap()
    };
    // Accept all: no revision is left, and the text is the new summary.
    let mut all = settled(true, None);
    assert_eq!(authors(&mut all), vec![]);
    assert_eq!(text(&mut all, Revisions::Accepted), accepted);
    // Reject all: A. Lark's paragraph goes with its mark.
    let mut none = settled(false, None);
    assert_eq!(authors(&mut none), vec![]);
    assert_eq!(text(&mut none, Revisions::Accepted), rejected_original);
    // By one author: the other's revisions stay, and settling them next
    // gives what settling all at once gives.
    for accept in [true, false] {
        for (first, second) in [("A. Lark", "P. Tanager"), ("P. Tanager", "A. Lark")] {
            let mut d = settled(accept, Some(first));
            let left = authors(&mut d);
            assert!(
                left.iter().all(|(a, _)| a == second),
                "accept {accept} by {first}: {left:?}"
            );
            settle(&mut d, accept, Some(second)).unwrap();
            assert_eq!(authors(&mut d), vec![]);
            let want = if accept {
                &accepted
            } else {
                &rejected_original
            };
            assert_eq!(
                &text(&mut d, Revisions::Accepted),
                want,
                "{first} then {second}"
            );
        }
    }
    // Accepting A. Lark's insertion leaves P. Tanager's replacement whole.
    let mut d = settled(true, Some("A. Lark"));
    let left = authors(&mut d);
    assert!(
        left.contains(&("P. Tanager".into(), "Deletion".into())),
        "{left:?}"
    );
    assert!(
        left.contains(&("P. Tanager".into(), "Insertion".into())),
        "{left:?}"
    );
    // Rejecting P. Tanager's change gives A. Lark's insertion back whole.
    let mut d = settled(false, Some("P. Tanager"));
    let left = authors(&mut d);
    assert!(
        !left.is_empty() && left.iter().all(|(a, k)| a == "A. Lark" && k == "Insertion"),
        "{left:?}"
    );
    assert_eq!(text(&mut d, Revisions::Accepted), accepted_original);
}
