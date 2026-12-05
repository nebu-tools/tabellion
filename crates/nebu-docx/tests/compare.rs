//! Integration and property tests for `nebu_docx::compare`.

mod support;

use std::collections::HashSet;
use std::time::Instant;

use nebu_docx::revise::settle;
use nebu_docx::xml::Tree;
use nebu_docx::{CompareOptions, Document, Revisions, TextOptions, Track, compare, ns};
use proptest::prelude::*;

const W: &str = ns::W;

fn fixed_opts(author: &str) -> CompareOptions {
    CompareOptions {
        track: Track {
            author: author.to_string(),
            date: "2026-06-30T10:00:00Z".to_string(),
        },
    }
}

/// Builds a valid `.docx` by replacing `<w:body>...</w:body>` in the sample
/// template with `body_inner` plus the sample's trailing `<w:sectPr>`.
fn doc_with_body(body_inner: &str) -> Document {
    let sample_xml =
        String::from_utf8(support::entry(&support::sample(), "word/document.xml")).unwrap();
    let body_start = sample_xml.find("<w:body>").unwrap() + "<w:body>".len();
    let sect_start = sample_xml.find("<w:sectPr").unwrap();
    let mut xml = String::with_capacity(sample_xml.len() + body_inner.len());
    xml.push_str(&sample_xml[..body_start]);
    xml.push_str(body_inner);
    xml.push_str(&sample_xml[sect_start..]);
    let bytes = support::sample_with(&[("word/document.xml", Some(xml.into_bytes()))]);
    Document::from_bytes(bytes).unwrap()
}

fn visible_text(doc: &mut Document, revisions: Revisions) -> String {
    doc.views().unwrap().text(&TextOptions {
        revisions,
        ..TextOptions::default()
    })
}

fn table_grids(doc: &mut Document) -> Vec<Vec<Vec<Option<String>>>> {
    let views = doc.views().unwrap();
    views.tables().iter().map(|t| t.rows.clone()).collect()
}

/// Checks the core invariants on a `compare` output:
/// 1. Full ECMA-376 XSD validation passes.
/// 2. All revision `w:id` attributes across `word/document.xml` are unique.
/// 3. `settle(diff, accept = true)` has exact same text & table grids as accepted `new`.
/// 4. `settle(diff, accept = false)` has exact same text & table grids as accepted `old`.
fn assert_invariants(old: &Document, new: &Document, diff: &Document) {
    let diff_bytes = diff.to_bytes().unwrap();
    let xsd_errors = support::xsd::validate_docx(&diff_bytes);
    assert!(
        xsd_errors.is_empty(),
        "diff.docx failed ECMA-376 XSD validation: {xsd_errors:#?}"
    );

    // Check unique revision IDs in word/document.xml.
    let doc_xml = support::entry(&diff_bytes, "word/document.xml");
    let tree = Tree::parse(doc_xml).unwrap();
    let mut seen_ids = HashSet::new();
    for n in tree.descendants(tree.root_element()).unwrap() {
        let Some(name) = tree.name(n).unwrap() else {
            continue;
        };
        if name.namespace == Some(W)
            && (matches!(
                name.local,
                "ins" | "del" | "moveFrom" | "moveTo" | "cellIns" | "cellDel" | "cellMerge"
            ) || name.local.ends_with("Change"))
            && let Some(id) = tree.attribute(n, Some(W), "id").unwrap()
        {
            assert!(
                seen_ids.insert(id.into_owned()),
                "duplicate revision w:id on {}",
                name.local
            );
        }
    }

    // Compare settled accepted diff against accepted new.
    let mut expected_new = Document::from_bytes(new.to_bytes().unwrap()).unwrap();
    settle(&mut expected_new, true, None).unwrap();
    let mut settled_accept = Document::from_bytes(diff_bytes.clone()).unwrap();
    settle(&mut settled_accept, true, None).unwrap();
    assert_eq!(
        visible_text(&mut settled_accept, Revisions::Accepted),
        visible_text(&mut expected_new, Revisions::Accepted),
        "settle(accept) text mismatch"
    );
    assert_eq!(
        table_grids(&mut settled_accept),
        table_grids(&mut expected_new),
        "settle(accept) table grid mismatch"
    );

    // Compare settled rejected diff against accepted old.
    let mut expected_old = Document::from_bytes(old.to_bytes().unwrap()).unwrap();
    settle(&mut expected_old, true, None).unwrap();
    let mut settled_reject = Document::from_bytes(diff_bytes).unwrap();
    settle(&mut settled_reject, false, None).unwrap();
    assert_eq!(
        visible_text(&mut settled_reject, Revisions::Accepted),
        visible_text(&mut expected_old, Revisions::Accepted),
        "settle(reject) text mismatch"
    );
    assert_eq!(
        table_grids(&mut settled_reject),
        table_grids(&mut expected_old),
        "settle(reject) table grid mismatch"
    );
}

#[test]
fn identical_documents_are_byte_for_byte_identical() {
    let raw = support::sample();
    let old = Document::from_bytes(raw.clone()).unwrap();
    let new = Document::from_bytes(raw.clone()).unwrap();

    let (diff, report) = compare(&old, &new, &fixed_opts("Reviewer")).unwrap();
    assert_eq!(report.blocks_changed, 0);
    assert_eq!(report.blocks_inserted, 0);
    assert_eq!(report.blocks_deleted, 0);
    assert_eq!(report.format_changes, 0);
    assert!(report.blocks_unchanged > 0);
    assert_eq!(
        diff.to_bytes().unwrap(),
        raw,
        "identical documents must produce byte-for-byte identical output"
    );
}

#[test]
fn word_level_insert_delete_and_substitute() {
    let old = doc_with_body(
        r#"<w:p><w:r><w:t>The quick brown fox jumps over the lazy dog.</w:t></w:r></w:p>"#,
    );
    let new = doc_with_body(
        r#"<w:p><w:r><w:t>The fast brown wolf leaps over the very lazy dog.</w:t></w:r></w:p>"#,
    );

    let (diff, report) = compare(&old, &new, &fixed_opts("A. Lark")).unwrap();
    assert_eq!(report.blocks_changed, 1);
    assert_eq!(report.blocks_inserted, 0);
    assert_eq!(report.blocks_deleted, 0);

    let xml = String::from_utf8(support::entry(
        &diff.to_bytes().unwrap(),
        "word/document.xml",
    ))
    .unwrap();
    assert!(xml.contains("<w:delText>quick</w:delText>"));
    assert!(xml.contains("<w:t>fast</w:t>"));
    assert!(xml.contains("<w:delText>fox</w:delText>"));
    assert!(xml.contains("<w:t>wolf</w:t>"));
    assert!(xml.contains("w:author=\"A. Lark\""));
    assert_invariants(&old, &new, &diff);
}

#[test]
fn paragraph_insertions_deletions_and_reordering() {
    let old = doc_with_body(concat!(
        r#"<w:p><w:r><w:t>First paragraph.</w:t></w:r></w:p>"#,
        r#"<w:p><w:r><w:t>Second paragraph to remove.</w:t></w:r></w:p>"#,
        r#"<w:p><w:r><w:t>Third paragraph stays.</w:t></w:r></w:p>"#,
        r#"<w:p><w:r><w:t>Fourth paragraph moves.</w:t></w:r></w:p>"#,
    ));
    let new = doc_with_body(concat!(
        r#"<w:p><w:r><w:t>Fourth paragraph moves.</w:t></w:r></w:p>"#,
        r#"<w:p><w:r><w:t>First paragraph.</w:t></w:r></w:p>"#,
        r#"<w:p><w:r><w:t>Third paragraph stays.</w:t></w:r></w:p>"#,
        r#"<w:p><w:r><w:t>Brand new ending.</w:t></w:r></w:p>"#,
    ));

    let (diff, report) = compare(&old, &new, &fixed_opts("A. Lark")).unwrap();
    assert!(report.blocks_unchanged >= 2);
    assert!(report.blocks_inserted >= 1);
    assert!(report.blocks_deleted >= 1);
    assert_invariants(&old, &new, &diff);
}

#[test]
fn formatting_only_rpr_change_records_old_run_properties() {
    let old = doc_with_body(
        r#"<w:p><w:r><w:rPr><w:i/></w:rPr><w:t>Important</w:t></w:r><w:r><w:t xml:space="preserve"> note here.</w:t></w:r></w:p>"#,
    );
    let new = doc_with_body(
        r#"<w:p><w:r><w:rPr><w:b/><w:color w:val="C00000"/><w:sz w:val="28"/></w:rPr><w:t>Important</w:t></w:r><w:r><w:t xml:space="preserve"> note here.</w:t></w:r></w:p>"#,
    );

    let (diff, report) = compare(&old, &new, &fixed_opts("Editor")).unwrap();
    assert_eq!(report.blocks_changed, 1);
    assert_eq!(report.format_changes, 1);

    let xml = String::from_utf8(support::entry(
        &diff.to_bytes().unwrap(),
        "word/document.xml",
    ))
    .unwrap();
    assert!(xml.contains("<w:rPrChange "), "expected rPrChange in {xml}");
    assert!(
        xml.contains("<w:i/>"),
        "expected old italic inside rPrChange"
    );
    assert!(xml.contains("<w:b/>"), "expected new bold in rPr");
    assert!(
        !xml.contains("<w:ins "),
        "formatting-only change should not insert text"
    );
    assert!(
        !xml.contains("<w:del "),
        "formatting-only change should not delete text"
    );
    assert_invariants(&old, &new, &diff);
}

#[test]
fn formatting_only_ppr_change_records_old_paragraph_properties() {
    let old = doc_with_body(
        r#"<w:p><w:pPr><w:pStyle w:val="BodyText"/><w:jc w:val="left"/></w:pPr><w:r><w:t>Section overview</w:t></w:r></w:p>"#,
    );
    let new = doc_with_body(
        r#"<w:p><w:pPr><w:pStyle w:val="Heading1"/><w:jc w:val="center"/></w:pPr><w:r><w:t>Section overview</w:t></w:r></w:p>"#,
    );

    let (diff, report) = compare(&old, &new, &fixed_opts("Editor")).unwrap();
    assert_eq!(report.blocks_changed, 1);
    assert_eq!(report.format_changes, 1);

    let xml = String::from_utf8(support::entry(
        &diff.to_bytes().unwrap(),
        "word/document.xml",
    ))
    .unwrap();
    assert!(xml.contains("<w:pPrChange "), "expected pPrChange in {xml}");
    assert!(
        xml.contains(r#"<w:pStyle w:val="BodyText"/>"#),
        "expected old style inside pPrChange"
    );
    assert!(
        xml.contains(r#"<w:pStyle w:val="Heading1"/>"#),
        "expected new style in pPr"
    );
    assert_invariants(&old, &new, &diff);
}

#[test]
fn table_row_and_cell_diff() {
    let tbl = |rows: &[(&str, &str)]| {
        let mut s = String::from(
            r#"<w:tbl><w:tblPr><w:tblW w:w="0" w:type="auto"/></w:tblPr><w:tblGrid><w:gridCol w:w="3000"/><w:gridCol w:w="3000"/></w:tblGrid>"#,
        );
        for (a, b) in rows {
            s.push_str(&format!(
                r#"<w:tr><w:tc><w:tcPr><w:tcW w:w="3000" w:type="dxa"/></w:tcPr><w:p><w:r><w:t>{a}</w:t></w:r></w:p></w:tc><w:tc><w:tcPr><w:tcW w:w="3000" w:type="dxa"/></w:tcPr><w:p><w:r><w:t>{b}</w:t></w:r></w:p></w:tc></w:tr>"#
            ));
        }
        s.push_str("</w:tbl>");
        s
    };

    let old = doc_with_body(&tbl(&[
        ("Site", "Count"),
        ("North", "12"),
        ("East", "9"),
        ("West", "7"),
    ]));
    let new = doc_with_body(&tbl(&[
        ("Site", "Count"),
        ("North", "15"),
        ("South", "14"),
        ("West", "7"),
    ]));

    let (diff, report) = compare(&old, &new, &fixed_opts("Analyst")).unwrap();
    assert_eq!(report.blocks_changed, 1);

    let xml = String::from_utf8(support::entry(
        &diff.to_bytes().unwrap(),
        "word/document.xml",
    ))
    .unwrap();
    assert!(xml.contains("<w:delText>12</w:delText>"));
    assert!(xml.contains("<w:t>15</w:t>"));
    assert_invariants(&old, &new, &diff);
}

#[test]
fn table_incompatible_columns_falls_back_cleanly() {
    let old = doc_with_body(concat!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="0" w:type="auto"/></w:tblPr>"#,
        r#"<w:tblGrid><w:gridCol w:w="3000"/><w:gridCol w:w="3000"/></w:tblGrid>"#,
        r#"<w:tr><w:tc><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#,
    ));
    let new = doc_with_body(concat!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="0" w:type="auto"/></w:tblPr>"#,
        r#"<w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid>"#,
        r#"<w:tr><w:tc><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>C</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#,
    ));

    let (diff, _report) = compare(&old, &new, &fixed_opts("Analyst")).unwrap();
    assert_invariants(&old, &new, &diff);
}

#[test]
fn fields_hyperlinks_equations_and_bookmarks_stay_valid() {
    let old = doc_with_body(concat!(
        r#"<w:p><w:bookmarkStart w:id="1" w:name="sec1"/><w:r><w:t>See </w:t></w:r>"#,
        r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> SEQ Table </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>1</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>"#,
        r#"<w:r><w:t> old suffix.</w:t></w:r><w:bookmarkEnd w:id="1"/></w:p>"#,
        r#"<w:p><w:r><w:t>Link: </w:t></w:r><w:hyperlink w:anchor="sec1"><w:r><w:t>jump</w:t></w:r></w:hyperlink></w:p>"#,
        r#"<w:p><w:r><w:t>Deleted bookmark para.</w:t></w:r><w:bookmarkStart w:id="1" w:name="dup"/><w:bookmarkEnd w:id="1"/></w:p>"#,
    ));
    let new = doc_with_body(concat!(
        r#"<w:p><w:bookmarkStart w:id="1" w:name="sec1"/><w:r><w:t>See </w:t></w:r>"#,
        r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> SEQ Table </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>1</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>"#,
        r#"<w:r><w:t> new suffix.</w:t></w:r><w:bookmarkEnd w:id="1"/></w:p>"#,
        r#"<w:p><w:r><w:t>Link: </w:t></w:r><w:hyperlink w:anchor="sec1"><w:r><w:t>go</w:t></w:r></w:hyperlink></w:p>"#,
    ));

    let (diff, _report) = compare(&old, &new, &fixed_opts("Reviewer")).unwrap();
    assert_invariants(&old, &new, &diff);
}

#[test]
fn pending_revisions_in_inputs_settle_cleanly() {
    let old = doc_with_body(
        r#"<w:p><w:r><w:t>Alpha </w:t></w:r><w:del w:id="1" w:author="OldAuthor" w:date="2026-01-01T00:00:00Z"><w:r><w:delText>removed </w:delText></w:r></w:del><w:ins w:id="2" w:author="OldAuthor" w:date="2026-01-01T00:00:00Z"><w:r><w:t>beta</w:t></w:r></w:ins></w:p>"#,
    );
    let new = doc_with_body(
        r#"<w:p><w:r><w:t>Alpha </w:t></w:r><w:ins w:id="1" w:author="NewAuthor" w:date="2026-02-01T00:00:00Z"><w:r><w:t>gamma</w:t></w:r></w:ins></w:p>"#,
    );

    let (diff, _report) = compare(&old, &new, &fixed_opts("Comparator")).unwrap();
    assert_invariants(&old, &new, &diff);
}

#[test]
fn untouched_blocks_keep_exact_xml_bytes_and_zip_records() {
    // Use unusual attribute order, single quotes, and comments on an untouched
    // paragraph in `new` to prove its bytes are copied verbatim.
    let untouched = r#"<w:p ><w:pPr><w:pStyle  w:val = 'Heading1' /></w:pPr><!-- untouched --><w:r><w:t>Kept verbatim</w:t></w:r></w:p>"#;
    let old = doc_with_body(&format!(
        "{untouched}<w:p><w:r><w:t>Old second line.</w:t></w:r></w:p>"
    ));
    let new = doc_with_body(&format!(
        "{untouched}<w:p><w:r><w:t>New second line.</w:t></w:r></w:p>"
    ));

    let (diff, report) = compare(&old, &new, &fixed_opts("Reviewer")).unwrap();
    assert_eq!(report.blocks_unchanged, 1);
    assert_eq!(report.blocks_changed, 1);

    let diff_bytes = diff.to_bytes().unwrap();
    let xml = String::from_utf8(support::entry(&diff_bytes, "word/document.xml")).unwrap();
    assert!(
        xml.contains(untouched),
        "untouched block must keep its exact XML bytes"
    );

    // Untouched zip entry `word/styles.xml` must stay byte-identical.
    assert_eq!(
        support::entry(&diff_bytes, "word/styles.xml"),
        support::entry(&new.to_bytes().unwrap(), "word/styles.xml")
    );
    assert_invariants(&old, &new, &diff);
}

#[test]
fn unusual_namespace_prefix_and_equations_work() {
    let old_xml = support::reprefix(
        &String::from_utf8(support::entry(
            &doc_with_body(concat!(
                r#"<w:p><w:r><w:t>Before </w:t></w:r>"#,
                r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:r><m:t>x+1</m:t></m:r></m:oMath>"#,
                r#"<w:r><w:t> old end.</w:t></w:r></w:p>"#,
            ))
            .to_bytes()
            .unwrap(),
            "word/document.xml",
        ))
        .unwrap(),
        "x",
    );
    let new_xml = support::reprefix(
        &String::from_utf8(support::entry(
            &doc_with_body(concat!(
                r#"<w:p><w:r><w:t>Before </w:t></w:r>"#,
                r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:r><m:t>x+1</m:t></m:r></m:oMath>"#,
                r#"<w:r><w:t> new end.</w:t></w:r></w:p>"#,
            ))
            .to_bytes()
            .unwrap(),
            "word/document.xml",
        ))
        .unwrap(),
        "x",
    );
    let old = Document::from_bytes(support::sample_with(&[(
        "word/document.xml",
        Some(old_xml.into_bytes()),
    )]))
    .unwrap();
    let new = Document::from_bytes(support::sample_with(&[(
        "word/document.xml",
        Some(new_xml.into_bytes()),
    )]))
    .unwrap();

    let (diff, report) = compare(&old, &new, &fixed_opts("Reviewer")).unwrap();
    assert_eq!(report.blocks_changed, 1);
    assert_invariants(&old, &new, &diff);
}

#[test]
fn thousand_paragraph_comparison_is_fast() {
    let mut old_body = String::new();
    let mut new_body = String::new();
    for i in 0..1000 {
        old_body.push_str(&format!(
            "<w:p><w:r><w:t>Paragraph {i} contains stable text for timing checks.</w:t></w:r></w:p>"
        ));
        if i % 50 == 0 {
            new_body.push_str(&format!(
                "<w:p><w:r><w:t>Paragraph {i} contains updated text for timing checks.</w:t></w:r></w:p>"
            ));
        } else if i == 333 {
            // Deleted paragraph
        } else {
            new_body.push_str(&format!(
                "<w:p><w:r><w:t>Paragraph {i} contains stable text for timing checks.</w:t></w:r></w:p>"
            ));
            if i == 666 {
                new_body.push_str(
                    "<w:p><w:r><w:t>Inserted paragraph right after 666.</w:t></w:r></w:p>",
                );
            }
        }
    }
    let old = doc_with_body(&old_body);
    let new = doc_with_body(&new_body);

    let t0 = Instant::now();
    let (diff, report) = compare(&old, &new, &fixed_opts("Bench")).unwrap();
    let elapsed = t0.elapsed();

    assert_eq!(report.blocks_changed, 20);
    assert_eq!(report.blocks_deleted, 1);
    assert_eq!(report.blocks_inserted, 1);
    assert_eq!(report.blocks_unchanged, 979);
    assert!(
        elapsed.as_secs_f64() < 1.0,
        "1000-paragraph compare took {elapsed:?}, expected < 1s"
    );
    assert_invariants(&old, &new, &diff);
}

// ---------------------------------------------------------------------------
// Proptest: randomized documents always satisfy settle(accept)==new,
// settle(reject)==old, XSD validity, and unique revision IDs.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum GenBlock {
    Para {
        style: Option<&'static str>,
        runs: Vec<(bool, bool, String)>, // (bold, italic, text)
    },
    Table {
        rows: Vec<Vec<String>>,
    },
}

fn gen_word() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("alpha".to_string()),
        Just("beta".to_string()),
        Just("gamma".to_string()),
        Just("delta".to_string()),
        Just("north".to_string()),
        Just("south".to_string()),
        Just("12.5".to_string()),
        Just("42".to_string()),
    ]
}

fn gen_sentence() -> impl Strategy<Value = String> {
    prop::collection::vec(gen_word(), 0..6).prop_map(|ws| ws.join(" "))
}

fn gen_block() -> impl Strategy<Value = GenBlock> {
    prop_oneof![
        3 => (
            prop_oneof![Just(None), Just(Some("BodyText")), Just(Some("Heading1"))],
            prop::collection::vec((any::<bool>(), any::<bool>(), gen_sentence()), 1..3),
        )
            .prop_map(|(style, runs)| GenBlock::Para { style, runs }),
        1 => (1usize..=3, 1usize..=3).prop_flat_map(|(nrows, ncols)| {
            prop::collection::vec(prop::collection::vec(gen_sentence(), ncols), nrows)
                .prop_map(|rows| GenBlock::Table { rows })
        }),
    ]
}

fn render_blocks(blocks: &[GenBlock]) -> String {
    let mut out = String::new();
    for b in blocks {
        match b {
            GenBlock::Para { style, runs } => {
                out.push_str("<w:p>");
                if let Some(st) = style {
                    out.push_str(&format!(r#"<w:pPr><w:pStyle w:val="{st}"/></w:pPr>"#));
                }
                for (bold, italic, txt) in runs {
                    out.push_str("<w:r>");
                    if *bold || *italic {
                        out.push_str("<w:rPr>");
                        if *bold {
                            out.push_str("<w:b/>");
                        }
                        if *italic {
                            out.push_str("<w:i/>");
                        }
                        out.push_str("</w:rPr>");
                    }
                    out.push_str(&format!(r#"<w:t xml:space="preserve">{txt}</w:t>"#));
                    out.push_str("</w:r>");
                }
                out.push_str("</w:p>");
            }
            GenBlock::Table { rows } => {
                let ncols = rows.first().map(|r| r.len()).unwrap_or(1);
                out.push_str(
                    r#"<w:tbl><w:tblPr><w:tblW w:w="0" w:type="auto"/></w:tblPr><w:tblGrid>"#,
                );
                for _ in 0..ncols {
                    out.push_str(r#"<w:gridCol w:w="2400"/>"#);
                }
                out.push_str("</w:tblGrid>");
                for row in rows {
                    out.push_str("<w:tr>");
                    for cell in row {
                        out.push_str(&format!(
                            r#"<w:tc><w:tcPr><w:tcW w:w="2400" w:type="dxa"/></w:tcPr><w:p><w:r><w:t xml:space="preserve">{cell}</w:t></w:r></w:p></w:tc>"#
                        ));
                    }
                    out.push_str("</w:tr>");
                }
                out.push_str("</w:tbl>");
            }
        }
    }
    out
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn proptest_compare_satisfies_settle_and_xsd_invariants(
        old_blocks in prop::collection::vec(gen_block(), 1..7),
        new_blocks in prop::collection::vec(gen_block(), 1..7),
    ) {
        let old = doc_with_body(&render_blocks(&old_blocks));
        let new = doc_with_body(&render_blocks(&new_blocks));
        let (diff, _report) = compare(&old, &new, &fixed_opts("PropTester")).unwrap();
        assert_invariants(&old, &new, &diff);
    }
}
