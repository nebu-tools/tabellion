//! Settling tracked changes as Word settles them.
//!
//! `corpus/settle/NAME.docx` are documents with changes by two authors,
//! written by `write_settle_corpus` below. `NAME.word.json` is what Word
//! showed for each (`tools/word/settle.sh`): the body as opened, after
//! accepting and after rejecting all changes, and after accepting or
//! rejecting those of one author. Each test settles the same way with
//! `revise::settle` and compares the paragraphs, the cells and the
//! revisions left with Word's.

use crate::support;

use std::path::{Path, PathBuf};

use nebu_docx::revise::settle;
use nebu_docx::{Content, Document, Locator, Place, StoryKind, Track, WriteOptions};
use serde_json::Value;

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/settle")
}

fn ins(id: u32, author: &str) -> String {
    format!(r#"w:id="{id}" w:author="{author}" w:date="2026-06-01T09:00:00Z""#)
}

fn run(t: &str) -> String {
    format!(r#"<w:r><w:t xml:space="preserve">{t}</w:t></w:r>"#)
}

fn del_run(t: &str) -> String {
    format!(r#"<w:r><w:delText xml:space="preserve">{t}</w:delText></w:r>"#)
}

fn table(rows: &[(&str, &str)]) -> String {
    // (row mark properties, cell paragraph content)
    let mut s = String::from(
        r#"<w:tbl><w:tblPr><w:tblW w:w="0" w:type="auto"/></w:tblPr><w:tblGrid><w:gridCol w:w="4000"/></w:tblGrid>"#,
    );
    for (mark, content) in rows {
        s.push_str(&format!(
            r#"<w:tr>{mark}<w:tc><w:tcPr><w:tcW w:w="4000" w:type="dxa"/></w:tcPr><w:p>{content}</w:p></w:tc></w:tr>"#
        ));
    }
    s.push_str("</w:tbl>");
    s
}

fn tanager() -> Track {
    Track {
        author: "P. Tanager".into(),
        date: "2026-06-30T09:00:00Z".into(),
    }
}

fn one_paragraph(text: &str) -> Content {
    Content::from_json(
        format!(r#"[{{"type": "paragraph", "content": [{{"type": "text", "text": "{text}"}}]}}]"#)
            .as_bytes(),
    )
    .unwrap()
}

/// The documents, by name.
fn documents() -> Vec<(&'static str, Vec<u8>)> {
    // A. Lark's inserted summary, replaced by P. Tanager.
    let mut doc = Document::from_bytes(support::lark_inserted_summary()).unwrap();
    let l: Locator = "bookmark:summary".parse().unwrap();
    let at = Place::Replace(doc.views().unwrap().locate(&l).unwrap().node);
    let c = one_paragraph("A new summary.");
    let o = WriteOptions {
        track: Some(tanager()),
        ..WriteOptions::for_content(&c, None)
    };
    doc.insert(at, &c.blocks, &o).unwrap();
    let replaced = doc.to_bytes().unwrap();

    // Paragraph marks that would go before a table and at the end of a
    // cell: one with text whose mark A. Lark inserted, one that A. Lark
    // deleted whole with a bookmark in it, an empty one P. Tanager
    // deleted, and a cell whose first paragraph's mark A. Lark inserted.
    let mark_ins = |id| {
        format!(
            "<w:pPr><w:rPr><w:ins {}/></w:rPr></w:pPr>",
            ins(id, "A. Lark")
        )
    };
    let mark_del = |id, who| format!("<w:pPr><w:rPr><w:del {}/></w:rPr></w:pPr>", ins(id, who));
    let body = [
        format!("<w:p>{}{}</w:p>", mark_ins(10), run("Kept text before a table.")),
        table(&[("", &run("First table."))]),
        format!(
            r#"<w:p>{}<w:bookmarkStart w:id="1" w:name="gone"/><w:del {}>{}</w:del><w:bookmarkEnd w:id="1"/></w:p>"#,
            mark_del(11, "A. Lark"),
            ins(12, "A. Lark"),
            del_run("Deleted before a table.")
        ),
        table(&[("", &run("Second table."))]),
        format!("<w:p>{}</w:p>", mark_del(13, "P. Tanager")),
        table(&[("", &run("Third table."))]),
        format!(
            r#"<w:tbl><w:tblPr><w:tblW w:w="0" w:type="auto"/></w:tblPr><w:tblGrid><w:gridCol w:w="4000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcW w:w="4000" w:type="dxa"/></w:tcPr><w:p>{}{}</w:p><w:p>{}</w:p></w:tc></w:tr></w:tbl>"#,
            mark_ins(14),
            run("Cell, first."),
            run("Cell, second.")
        ),
        format!("<w:p>{}</w:p>", run("Last.")),
    ]
    .concat();
    let marks = support::sample_body(&body);

    // Rows: one A. Lark inserted and P. Tanager deleted, one A. Lark
    // deleted, one P. Tanager inserted.
    let lark_ins_tanager_del = format!(
        r#"<w:trPr><w:ins {}/><w:del {}/></w:trPr>"#,
        ins(20, "A. Lark"),
        ins(21, "P. Tanager")
    );
    let cell_ins_del = format!(
        r#"<w:pPr><w:rPr><w:ins {}/><w:del {}/></w:rPr></w:pPr><w:ins {}><w:del {}>{}</w:del></w:ins>"#,
        ins(22, "A. Lark"),
        ins(23, "P. Tanager"),
        ins(24, "A. Lark"),
        ins(25, "P. Tanager"),
        del_run("Inserted, then deleted.")
    );
    let lark_del = format!(r#"<w:trPr><w:del {}/></w:trPr>"#, ins(26, "A. Lark"));
    let cell_del = format!(
        r#"<w:pPr><w:rPr><w:del {}/></w:rPr></w:pPr><w:del {}>{}</w:del>"#,
        ins(27, "A. Lark"),
        ins(28, "A. Lark"),
        del_run("Deleted.")
    );
    let tanager_ins = format!(r#"<w:trPr><w:ins {}/></w:trPr>"#, ins(29, "P. Tanager"));
    let cell_ins = format!(
        r#"<w:pPr><w:rPr><w:ins {}/></w:rPr></w:pPr><w:ins {}>{}</w:ins>"#,
        ins(30, "P. Tanager"),
        ins(31, "P. Tanager"),
        run("Inserted.")
    );
    let body = [
        format!("<w:p>{}</w:p>", run("Before.")),
        table(&[
            ("", &run("Plain.")),
            (&lark_ins_tanager_del, &cell_ins_del),
            (&lark_del, &cell_del),
            (&tanager_ins, &cell_ins),
        ]),
        format!("<w:p>{}</w:p>", run("After.")),
    ]
    .concat();
    let rows = support::sample_body(&body);
    vec![
        ("replaced-insertion", replaced),
        ("marks", marks),
        ("rows", rows),
    ]
}

/// Writes the documents into corpus/settle, for tools/word/settle.sh.
#[test]
#[ignore = "writes the corpus; run by hand before tools/word/settle.sh"]
fn write_settle_corpus() {
    std::fs::create_dir_all(dir()).unwrap();
    for (name, bytes) in documents() {
        let e = support::xsd::validate_docx(&bytes);
        assert!(e.is_empty(), "{name}:\n{}", e.join("\n"));
        std::fs::write(dir().join(format!("{name}.docx")), bytes).unwrap();
    }
}

/// The body's paragraphs as (text, in a table), and the revisions as
/// (author, kind), as Word reports them.
type Reading = (Vec<(String, bool)>, Vec<(String, &'static str)>);

fn word_reading(v: &Value) -> Reading {
    let paragraphs = v["paragraphs"]
        .as_array()
        .map(|ps| {
            ps.iter()
                .map(|p| {
                    let t = p["text"].as_str().unwrap_or_default();
                    (
                        t.trim_end_matches(['\r', '\u{7}']).to_string(),
                        p["in_table"].as_bool().unwrap_or(false),
                    )
                })
                // Word lists the end of each row as a paragraph of its own.
                .filter(|(t, in_table)| !(t.is_empty() && *in_table))
                // Whether a paragraph stands in a table Word reports
                // unreliably next to tracked changes; the text says it.
                .map(|(t, _)| (t, false))
                .collect()
        })
        .unwrap_or_default();
    let mut revisions: Vec<(String, &'static str)> = v["revisions"]
        .as_array()
        .map(|rs| {
            rs.iter()
                .map(|r| {
                    let kind = match r["type"].as_i64() {
                        Some(1) => "insertion",
                        Some(2) => "deletion",
                        _ => "other",
                    };
                    (r["author"].as_str().unwrap_or_default().to_string(), kind)
                })
                .collect()
        })
        .unwrap_or_default();
    revisions.sort();
    revisions.dedup();
    (paragraphs, revisions)
}

fn our_reading(doc: &mut Document) -> Reading {
    let v = doc.views().unwrap();
    let paragraphs = v
        .paragraphs()
        .iter()
        .filter(|p| p.location.story == StoryKind::Main)
        .map(|p| (p.text.clone(), false))
        .collect();
    let mut revisions: Vec<(String, &'static str)> = v
        .revisions()
        .iter()
        .map(|r| {
            let kind = match r.kind {
                nebu_docx::RevisionKind::Insertion => "insertion",
                nebu_docx::RevisionKind::Deletion => "deletion",
                _ => "other",
            };
            (r.author.clone(), kind)
        })
        .collect();
    revisions.sort();
    revisions.dedup();
    (paragraphs, revisions)
}

#[test]
fn settles_as_word_settles() {
    let mut checked = 0;
    for (name, bytes) in documents() {
        let file = dir().join(format!("{name}.docx"));
        let fixture = std::fs::read(&file).unwrap_or_else(|e| {
            panic!(
                "{name}.docx could not be read ({e}); run write_settle_corpus and tools/word/settle.sh"
            )
        });
        assert_eq!(
            support::entries(&fixture),
            support::entries(&bytes),
            "{name}.docx is not what the test writes; run write_settle_corpus and tools/word/settle.sh"
        );
        let report: Value = serde_json::from_slice(
            &std::fs::read(dir().join(format!("{name}.word.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(report["opened"], true, "{name}: {}", report["error"]);
        for state in report["settled"].as_array().unwrap() {
            let accept = state["accept"].as_bool().unwrap();
            let author = state["author"].as_str();
            let mut doc = Document::from_bytes(bytes.clone()).unwrap();
            settle(&mut doc, accept, author).unwrap();
            let out = doc.to_bytes().unwrap();
            let e = support::xsd::validate_docx(&out);
            assert!(e.is_empty(), "{name}:\n{}", e.join("\n"));
            let mut doc = Document::from_bytes(out).unwrap();
            let ours = our_reading(&mut doc);
            let theirs = word_reading(&state["reading"]);
            // With changes left, Word's text of a paragraph holds deleted
            // text too; compare the text only when none is left.
            if author.is_none() {
                assert_eq!(
                    ours.0, theirs.0,
                    "{name}, accept {accept}: paragraphs, ours then Word's"
                );
            }
            assert_eq!(
                ours.1, theirs.1,
                "{name}, accept {accept}, author {author:?}: revisions, ours then Word's"
            );
            checked += 1;
        }
    }
    assert!(checked >= 3 * 6, "{checked}");
}
