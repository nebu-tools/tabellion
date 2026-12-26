//! Settling revisions of two authors, on random documents.
//!
//! A document starts with pending revisions by A. Lark: inserted and
//! deleted paragraphs, text and paragraph marks, moved text, and table
//! rows inserted and deleted. P. Tanager then makes a random sequence of
//! tracked edits: blocks inserted before or after a paragraph or at the
//! end, a paragraph or the table replaced, a word replaced. Then:
//!
//! 1. accepting all leaves no revision, and the text is what the same
//!    edits give untracked on the original with its revisions accepted;
//! 2. rejecting all leaves no revision, and the text is the original's
//!    with its revisions rejected;
//! 3. accepting or rejecting one author's revisions leaves only the other
//!    author's, and settling those next gives what settling all gives.
//!
//! Every document written on the way is valid against the schemas.

use crate::support;

use nebu_docx::revise::{replace_in_paragraph, settle};
use nebu_docx::{BlockKind, Content, Document, Locator, Place, Revisions, TextOptions, Track};
use nebu_docx::{WriteOptions, xml::NodeId};
use proptest::prelude::*;
use support::edits::Rng;

const LARK: &str = "A. Lark";
const TANAGER: &str = "P. Tanager";

/// A paragraph of the starting document, and what A. Lark did to it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Shape {
    Plain,
    /// Text and mark inserted.
    Inserted,
    /// Text and mark deleted.
    Deleted,
    /// Only the mark inserted: rejecting it joins the next paragraph.
    MarkInserted,
    /// Some words inserted in the middle.
    WordsInserted,
    /// Some words deleted in the middle.
    WordsDeleted,
    /// Words moved from here to the next paragraph that receives them.
    MovedFrom,
    MovedTo,
}

struct Start {
    docx: Vec<u8>,
    /// The paragraphs by number, with their shape.
    paragraphs: Vec<Shape>,
}

fn attrs(id: &mut u32, author: &str) -> String {
    *id += 1;
    format!(r#"w:id="{id}" w:author="{author}" w:date="2026-06-01T09:00:00Z""#)
}

fn run(text: &str) -> String {
    format!(r#"<w:r><w:t xml:space="preserve">{text}</w:t></w:r>"#)
}

fn del_run(text: &str) -> String {
    format!(r#"<w:r><w:delText xml:space="preserve">{text}</w:delText></w:r>"#)
}

/// The starting body: paragraphs of every shape, and a table whose
/// first row is plain and whose other rows A. Lark inserted or deleted.
fn start(r: &mut Rng) -> Start {
    let mut id = 1000;
    let mut body = String::new();
    let mut paragraphs = Vec::new();
    let n = 3 + r.below(6);
    let mut moves = 0;
    for i in 0..n {
        let shape = match r.below(8) {
            0 | 1 => Shape::Plain,
            2 => Shape::Inserted,
            3 => Shape::Deleted,
            4 => Shape::MarkInserted,
            5 => Shape::WordsInserted,
            6 => Shape::WordsDeleted,
            _ if i + 1 < n => Shape::MovedFrom,
            _ => Shape::Plain,
        };
        // A move pairs this paragraph with the next one.
        let shape = if paragraphs.last() == Some(&Shape::MovedFrom) {
            Shape::MovedTo
        } else {
            shape
        };
        let tag = format!("p{i} ");
        let mark = match shape {
            Shape::Inserted | Shape::MarkInserted => {
                format!("<w:rPr><w:ins {}/></w:rPr>", attrs(&mut id, LARK))
            }
            Shape::Deleted => format!("<w:rPr><w:del {}/></w:rPr>", attrs(&mut id, LARK)),
            _ => String::new(),
        };
        let bookmark =
            format!(r#"<w:bookmarkStart w:id="{i}" w:name="b{i}"/><w:bookmarkEnd w:id="{i}"/>"#);
        let inner = match shape {
            Shape::Plain | Shape::MarkInserted => run(&format!("{tag}w{i} end.")),
            Shape::Inserted => format!(
                "<w:ins {}>{}</w:ins>",
                attrs(&mut id, LARK),
                run(&format!("{tag}w{i} new."))
            ),
            Shape::Deleted => format!(
                "<w:del {}>{}</w:del>",
                attrs(&mut id, LARK),
                del_run(&format!("{tag}w{i} old."))
            ),
            Shape::WordsInserted => format!(
                "{}<w:ins {}>{}</w:ins>{}",
                run(&format!("{tag}w{i} ")),
                attrs(&mut id, LARK),
                run("added "),
                run("end.")
            ),
            Shape::WordsDeleted => format!(
                "{}<w:del {}>{}</w:del>{}",
                run(&format!("{tag}w{i} ")),
                attrs(&mut id, LARK),
                del_run("gone "),
                run("end.")
            ),
            Shape::MovedFrom => {
                moves += 1;
                let a = attrs(&mut id, LARK);
                let b = attrs(&mut id, LARK);
                let start_id = id + 1;
                id += 1;
                format!(
                    r#"{}<w:moveFromRangeStart w:id="{start_id}" w:name="move{moves}" {}/><w:moveFrom {a}>{}</w:moveFrom><w:moveFromRangeEnd w:id="{start_id}"/>{}"#,
                    run(&format!("{tag}w{i} ")),
                    &b[b.find("w:author").unwrap()..],
                    del_run("moved "),
                    run("end.")
                )
                .replace("<w:delText", "<w:t")
                .replace("</w:delText>", "</w:t>")
            }
            Shape::MovedTo => {
                let a = attrs(&mut id, LARK);
                let b = attrs(&mut id, LARK);
                let start_id = id + 1;
                id += 1;
                format!(
                    r#"{}<w:moveToRangeStart w:id="{start_id}" w:name="move{moves}" {}/><w:moveTo {a}>{}</w:moveTo><w:moveToRangeEnd w:id="{start_id}"/>{}"#,
                    run(&format!("{tag}w{i} ")),
                    &b[b.find("w:author").unwrap()..],
                    run("moved "),
                    run("end.")
                )
            }
        };
        body.push_str(&format!(
            r#"<w:p><w:pPr><w:pStyle w:val="BodyText"/>{mark}</w:pPr>{bookmark}{inner}</w:p>"#
        ));
        paragraphs.push(shape);
    }
    // The table.
    body.push_str(r#"<w:tbl><w:tblPr><w:tblW w:w="0" w:type="auto"/></w:tblPr><w:tblGrid><w:gridCol w:w="3000"/><w:gridCol w:w="3000"/></w:tblGrid>"#);
    for row in 0..(1 + r.below(4)) {
        let mark = match (row, r.below(3)) {
            (0, _) | (_, 0) => String::new(),
            (_, 1) => format!("<w:trPr><w:ins {}/></w:trPr>", attrs(&mut id, LARK)),
            _ => format!("<w:trPr><w:del {}/></w:trPr>", attrs(&mut id, LARK)),
        };
        let deleted = mark.contains("w:del ");
        let inserted = mark.contains("w:ins ");
        body.push_str(&format!("<w:tr>{mark}"));
        for col in 0..2 {
            let text = format!("r{row}c{col}");
            let (content, pmark) = if deleted {
                (
                    format!("<w:del {}>{}</w:del>", attrs(&mut id, LARK), del_run(&text)),
                    format!("<w:rPr><w:del {}/></w:rPr>", attrs(&mut id, LARK)),
                )
            } else if inserted {
                (
                    format!("<w:ins {}>{}</w:ins>", attrs(&mut id, LARK), run(&text)),
                    format!("<w:rPr><w:ins {}/></w:rPr>", attrs(&mut id, LARK)),
                )
            } else {
                (run(&text), String::new())
            };
            body.push_str(&format!(
                r#"<w:tc><w:tcPr><w:tcW w:w="3000" w:type="dxa"/></w:tcPr><w:p><w:pPr>{pmark}</w:pPr>{content}</w:p></w:tc>"#
            ));
        }
        body.push_str("</w:tr>");
    }
    body.push_str("</w:tbl>");
    body.push_str(r#"<w:p><w:r><w:t>Last.</w:t></w:r></w:p>"#);
    Start {
        docx: support::sample_body(&body),
        paragraphs,
    }
}

/// One edit by P. Tanager.
#[derive(Debug, Clone)]
enum Op {
    Before(usize, String),
    After(usize, String),
    End(String),
    Replace(usize, String),
    ReplaceTable(String),
    Word(usize),
}

fn ops(r: &mut Rng, start: &Start) -> Vec<Op> {
    // A paragraph A. Lark deleted is not there once his revisions are
    // accepted; its bookmark then stands in the next paragraph.
    let targets: Vec<usize> = (0..start.paragraphs.len())
        .filter(|&i| start.paragraphs[i] != Shape::Deleted)
        .collect();
    let mut out = Vec::new();
    for k in 0..(1 + r.below(5)) {
        let text = format!("q{k} by Tanager.");
        if targets.is_empty() {
            out.push(match r.below(2) {
                0 => Op::End(text),
                _ => Op::ReplaceTable(text),
            });
            continue;
        }
        let i = targets[r.below(targets.len())];
        out.push(match r.below(6) {
            0 => Op::Before(i, text),
            1 => Op::After(i, text),
            2 => Op::End(text),
            3 => Op::Replace(i, text),
            4 => Op::ReplaceTable(text),
            _ => Op::Word(i),
        });
    }
    out
}

fn paragraph(text: &str) -> Content {
    Content::from_json(
        format!(r#"[{{"type": "paragraph", "content": [{{"type": "text", "text": "{text}"}}]}}]"#)
            .as_bytes(),
    )
    .unwrap()
}

fn bookmark(doc: &mut Document, i: usize) -> Option<NodeId> {
    let l: Locator = format!("bookmark:b{i}").parse().unwrap();
    doc.views().ok()?.locate(&l).ok().map(|f| f.node)
}

fn table(doc: &mut Document) -> Option<NodeId> {
    doc.views()
        .ok()?
        .blocks()
        .iter()
        .find(|b| b.kind == BlockKind::Table)
        .map(|b| b.node)
}

/// Applies one edit, tracked by P. Tanager or not; `None` if the target
/// is gone or the edit is refused.
fn apply(doc: &mut Document, op: &Op, tracked: bool) -> Option<()> {
    let track = tracked.then(|| Track {
        author: TANAGER.into(),
        date: "2026-06-30T09:00:00Z".into(),
    });
    let (place, text) = match op {
        Op::Before(i, t) => (Place::Before(bookmark(doc, *i)?), t),
        Op::After(i, t) => (Place::After(bookmark(doc, *i)?), t),
        Op::End(t) => (Place::End, t),
        Op::Replace(i, t) => (Place::Replace(bookmark(doc, *i)?), t),
        Op::ReplaceTable(t) => (Place::Replace(table(doc)?), t),
        Op::Word(i) => {
            let p = bookmark(doc, *i)?;
            let n =
                replace_in_paragraph(doc, p, &format!("w{i} "), &format!("x{i} "), track.as_ref())
                    .ok()?;
            return (n > 0).then_some(());
        }
    };
    let c = paragraph(text);
    let o = WriteOptions {
        track,
        ..WriteOptions::for_content(&c, None)
    };
    doc.insert(place, &c.blocks, &o).ok().map(|_| ())
}

fn text(doc: &mut Document, revisions: Revisions) -> String {
    doc.views().unwrap().text(&TextOptions {
        revisions,
        ..TextOptions::default()
    })
}

fn authors(doc: &mut Document) -> Vec<String> {
    doc.views()
        .unwrap()
        .revisions()
        .iter()
        .map(|r| r.author.clone())
        .collect()
}

/// Writes, checks against the schemas, and reads back.
fn written(doc: &Document) -> Document {
    let bytes = doc.to_bytes().unwrap();
    let errors = support::xsd::validate_docx(&bytes);
    assert!(errors.is_empty(), "\n{}", errors.join("\n"));
    Document::from_bytes(bytes).unwrap()
}

fn settled(doc: &Document, accept: bool, author: Option<&str>) -> Document {
    let mut d = Document::from_bytes(doc.to_bytes().unwrap()).unwrap();
    settle(&mut d, accept, author).unwrap();
    written(&d)
}

fn check(seed: u64) {
    let mut r = Rng(seed);
    let start = start(&mut r);
    let original = Document::from_bytes(start.docx.clone()).unwrap();
    let mut original = written(&original);
    let accepted_original = text(&mut original, Revisions::Accepted);
    let rejected_original = text(&mut original, Revisions::Rejected);
    // The reference: A. Lark's revisions accepted, then the edits
    // untracked.
    let mut reference = settled(&original, true, None);
    assert_eq!(text(&mut reference, Revisions::Accepted), accepted_original);
    let mut tracked = Document::from_bytes(original.to_bytes().unwrap()).unwrap();
    let ops = ops(&mut r, &start);
    // What P. Tanager replaced is a deletion in the tracked document and
    // gone from the reference; later edits leave it alone.
    let mut gone: Vec<Option<usize>> = Vec::new();
    for op in &ops {
        let target = match op {
            Op::Before(i, _) | Op::After(i, _) | Op::Replace(i, _) | Op::Word(i) => Some(Some(*i)),
            Op::ReplaceTable(_) => Some(None),
            Op::End(_) => None,
        };
        if target.is_some_and(|t| gone.contains(&t)) {
            continue;
        }
        let mut attempt = Document::from_bytes(tracked.to_bytes().unwrap()).unwrap();
        if apply(&mut attempt, op, true).is_none() {
            continue;
        }
        let mut plain = Document::from_bytes(reference.to_bytes().unwrap()).unwrap();
        assert!(
            apply(&mut plain, op, false).is_some(),
            "{op:?} applies tracked only"
        );
        tracked = written(&attempt);
        reference = written(&plain);
        if let (Op::Replace(..) | Op::ReplaceTable(_), Some(t)) = (op, target) {
            gone.push(t);
        }
    }
    let want_accepted = text(&mut reference, Revisions::Accepted);
    // (1) and (2).
    let mut all = settled(&tracked, true, None);
    assert_eq!(
        authors(&mut all),
        Vec::<String>::new(),
        "accept all, {ops:?}"
    );
    assert_eq!(
        text(&mut all, Revisions::Accepted),
        want_accepted,
        "accept all, {ops:?}"
    );
    assert_eq!(
        text(&mut tracked, Revisions::Accepted),
        want_accepted,
        "the accepted view, {ops:?}"
    );
    let mut none = settled(&tracked, false, None);
    assert_eq!(
        authors(&mut none),
        Vec::<String>::new(),
        "reject all, {ops:?}"
    );
    assert_eq!(
        text(&mut none, Revisions::Accepted),
        rejected_original,
        "reject all, {ops:?}"
    );
    assert_eq!(
        text(&mut tracked, Revisions::Rejected),
        rejected_original,
        "the rejected view, {ops:?}"
    );
    // (3).
    for accept in [true, false] {
        let want = if accept {
            &want_accepted
        } else {
            &rejected_original
        };
        for (first, second) in [(LARK, TANAGER), (TANAGER, LARK)] {
            let mut one = settled(&tracked, accept, Some(first));
            let left = authors(&mut one);
            assert!(
                left.iter().all(|a| a == second),
                "accept {accept} by {first} leaves {left:?}, {ops:?}"
            );
            let mut both = settled(&one, accept, Some(second));
            assert_eq!(authors(&mut both), Vec::<String>::new());
            assert_eq!(
                &text(&mut both, Revisions::Accepted),
                want,
                "accept {accept}, {first} first, {ops:?}"
            );
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, ..ProptestConfig::default() })]

    #[test]
    fn two_authors_settle_as_word_settles(seed in any::<u64>()) {
        check(seed);
    }
}

#[test]
fn all_deleted_paragraphs_seed_passes() {
    check(2946789657247909365);
}
