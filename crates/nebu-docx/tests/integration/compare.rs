//! Integration and property tests for `nebu_docx::compare`.

use crate::support;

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
    let accept_bytes = settled_accept.to_bytes().unwrap();
    let accept_errs = support::xsd::validate_docx(&accept_bytes);
    assert!(
        accept_errs.is_empty(),
        "XSD errors after settle(accept): {accept_errs:#?}"
    );
    let accept_xml = String::from_utf8(support::entry(&accept_bytes, "word/document.xml")).unwrap();
    assert!(
        !accept_xml.contains("PrChange") && !accept_xml.contains("tblGridChange"),
        "pending property change after settle(accept): {accept_xml}"
    );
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
    let reject_bytes = settled_reject.to_bytes().unwrap();
    let reject_errs = support::xsd::validate_docx(&reject_bytes);
    assert!(
        reject_errs.is_empty(),
        "XSD errors after settle(reject): {reject_errs:#?}"
    );
    let reject_xml = String::from_utf8(support::entry(&reject_bytes, "word/document.xml")).unwrap();
    assert!(
        !reject_xml.contains("PrChange") && !reject_xml.contains("tblGridChange"),
        "pending property change after settle(reject): {reject_xml}"
    );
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

// ---------------------------------------------------------------------------
// Regression tests for PR #51 review findings (all 6 P1 + 2 P2)
// ---------------------------------------------------------------------------

fn replace_part(d: &Document, part: &str, value: Vec<u8>) -> Document {
    let mut entries = support::entries(&d.to_bytes().unwrap());
    if let Some((_, v)) = entries.iter_mut().find(|(n, _)| n == part) {
        *v = value;
    } else {
        entries.push((part.into(), value));
    }
    let refs: Vec<(&str, &[u8])> = entries
        .iter()
        .map(|(n, v)| (n.as_str(), v.as_slice()))
        .collect();
    Document::from_bytes(support::zip(&refs, false)).unwrap()
}

fn doc_xml(d: &Document) -> String {
    String::from_utf8(support::entry(&d.to_bytes().unwrap(), "word/document.xml")).unwrap()
}

fn settled_doc_xml(diff: &Document, accept: bool) -> String {
    let mut d = Document::from_bytes(diff.to_bytes().unwrap()).unwrap();
    settle(&mut d, accept, None).unwrap();
    let bytes = d.to_bytes().unwrap();
    let errs = support::xsd::validate_docx(&bytes);
    assert!(
        errs.is_empty(),
        "XSD errors after settle({accept}): {errs:#?}"
    );
    String::from_utf8(support::entry(&bytes, "word/document.xml")).unwrap()
}

fn with_link(d: Document, rid: &str, target: &str) -> Document {
    let rels = String::from_utf8(support::entry(
        &d.to_bytes().unwrap(),
        "word/_rels/document.xml.rels",
    ))
    .unwrap();
    replace_part(
        &d,
        "word/_rels/document.xml.rels",
        rels.replace(
            "</Relationships>",
            &format!(
                "<Relationship Id=\"{rid}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink\" Target=\"{target}\" TargetMode=\"External\"/></Relationships>"
            ),
        )
        .into_bytes(),
    )
}

fn picture_run(id: u32, rid: &str) -> String {
    format!(
        r#"<w:r><w:drawing><wp:inline xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><wp:extent cx="1000" cy="1000"/><wp:docPr id="{id}" name="picture"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{id}" name="picture"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{rid}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="1000" cy="1000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#
    )
}

fn with_image(d: Document, rid: &str, width: u32) -> Document {
    let rels = String::from_utf8(support::entry(
        &d.to_bytes().unwrap(),
        "word/_rels/document.xml.rels",
    ))
    .unwrap();
    let d = replace_part(
        &d,
        "word/_rels/document.xml.rels",
        rels.replace(
            "</Relationships>",
            &format!(
                "<Relationship Id=\"{rid}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"media/image1.png\"/></Relationships>"
            ),
        )
        .into_bytes(),
    );
    let ct = String::from_utf8(support::entry(
        &d.to_bytes().unwrap(),
        "[Content_Types].xml",
    ))
    .unwrap();
    let d = replace_part(
        &d,
        "[Content_Types].xml",
        ct.replace(
            "</Types>",
            "<Default Extension=\"png\" ContentType=\"image/png\"/></Types>",
        )
        .into_bytes(),
    );
    replace_part(&d, "word/media/image1.png", support::png(width, 10))
}

#[test]
fn formatting_revisions_settle_both_accept_and_reject() {
    let old = doc_with_body(
        r#"<w:p><w:pPr><w:jc w:val="left"/></w:pPr><w:r><w:rPr><w:i/></w:rPr><w:t>same</w:t></w:r></w:p>"#,
    );
    let new = doc_with_body(
        r#"<w:p><w:pPr><w:jc w:val="right"/></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t>same</w:t></w:r></w:p>"#,
    );
    let (diff, report) = compare(&old, &new, &fixed_opts("Editor")).unwrap();
    assert_eq!(report.blocks_changed, 1);
    assert_eq!(report.format_changes, 2);
    assert_invariants(&old, &new, &diff);

    let accepted = settled_doc_xml(&diff, true);
    assert!(!accepted.contains("rPrChange") && !accepted.contains("pPrChange"));
    assert!(accepted.contains(r#"w:val="right""#) && accepted.contains("<w:b/>"));
    assert!(!accepted.contains(r#"w:val="left""#) && !accepted.contains("<w:i/>"));

    let rejected = settled_doc_xml(&diff, false);
    assert!(!rejected.contains("rPrChange") && !rejected.contains("pPrChange"));
    assert!(rejected.contains(r#"w:val="left""#) && rejected.contains("<w:i/>"));
    assert!(!rejected.contains(r#"w:val="right""#) && !rejected.contains("<w:b/>"));
}

#[test]
fn existing_format_revisions_are_accepted_before_compare() {
    let old = doc_with_body(
        r#"<w:p><w:r><w:rPr><w:b/><w:rPrChange w:id="2" w:author="Previous" w:date="2026-01-01T00:00:00Z"><w:rPr><w:i/></w:rPr></w:rPrChange></w:rPr><w:t>same</w:t></w:r></w:p>"#,
    );
    let (diff, report) = compare(&old, &old, &fixed_opts("Editor")).unwrap();
    assert_eq!(report.blocks_changed, 0);
    let xml = doc_xml(&diff);
    assert!(
        !xml.contains("Previous"),
        "pre-existing format revision survived: {xml}"
    );
    assert!(!xml.contains("rPrChange"), "rPrChange survived: {xml}");
    assert!(xml.contains("<w:b/>"));
}

#[test]
fn deleted_hyperlink_relationship_survives_reject() {
    let old = with_link(
        doc_with_body(
            r#"<w:p><w:r><w:t>same</w:t></w:r><w:hyperlink r:id="rId9"><w:r><w:t>link</w:t></w:r></w:hyperlink></w:p>"#,
        ),
        "rId9",
        "https://old.example/",
    );
    let new = doc_with_body(r#"<w:p><w:r><w:t>same</w:t></w:r></w:p>"#);
    let (diff, _) = compare(&old, &new, &fixed_opts("Editor")).unwrap();
    assert_invariants(&old, &new, &diff);

    let rejected = settled_doc_xml(&diff, false);
    assert!(
        rejected.contains(r#"r:id="rId9""#),
        "lost hyperlink r:id: {rejected}"
    );
    let rels = String::from_utf8(support::entry(
        &diff.to_bytes().unwrap(),
        "word/_rels/document.xml.rels",
    ))
    .unwrap();
    assert!(
        rels.contains("https://old.example/"),
        "missing imported rel: {rels}"
    );
}

#[test]
fn deleted_image_and_media_part_survive_reject() {
    let old = with_image(
        doc_with_body(&format!(
            "<w:p>{}</w:p><w:p><w:r><w:t>keep</w:t></w:r></w:p>",
            picture_run(1, "rId9")
        )),
        "rId9",
        10,
    );
    let new = doc_with_body("<w:p><w:r><w:t>keep</w:t></w:r></w:p>");
    let (diff, _) = compare(&old, &new, &fixed_opts("Editor")).unwrap();
    assert_invariants(&old, &new, &diff);

    let rejected = settled_doc_xml(&diff, false);
    assert!(
        rejected.contains("w:drawing"),
        "reject lost deleted image: {rejected}"
    );
    assert_eq!(
        support::entry(&diff.to_bytes().unwrap(), "word/media/image1.png"),
        support::png(10, 10)
    );
}

#[test]
fn deleted_footnote_reference_and_bookmark_survive_reject() {
    let old = doc_with_body(
        r#"<w:p><w:bookmarkStart w:id="1" w:name="gone"/><w:r><w:t>gone</w:t><w:footnoteReference w:id="1"/></w:r><w:bookmarkEnd w:id="1"/></w:p><w:p><w:r><w:t>keep</w:t></w:r></w:p>"#,
    );
    let new = doc_with_body(r#"<w:p><w:r><w:t>keep</w:t></w:r></w:p>"#);
    let (diff, _) = compare(&old, &new, &fixed_opts("Editor")).unwrap();
    assert_invariants(&old, &new, &diff);

    let rejected = settled_doc_xml(&diff, false);
    assert!(
        rejected.contains("footnoteReference"),
        "lost footnoteReference: {rejected}"
    );
    assert!(
        rejected.contains("bookmarkStart"),
        "lost bookmarkStart: {rejected}"
    );
    assert!(
        rejected.contains("bookmarkEnd"),
        "lost bookmarkEnd: {rejected}"
    );
}

#[test]
fn imported_drawing_ids_are_deduplicated() {
    let old = with_image(
        doc_with_body(&format!(
            "<w:p><w:r><w:t>gone</w:t></w:r>{}</w:p><w:p><w:r><w:t>keep</w:t></w:r></w:p>",
            picture_run(1, "rId9")
        )),
        "rId9",
        10,
    );
    let new = with_image(
        doc_with_body(&format!(
            "<w:p><w:r><w:t>keep</w:t></w:r>{}</w:p>",
            picture_run(1, "rId9")
        )),
        "rId9",
        10,
    );
    let (diff, _) = compare(&old, &new, &fixed_opts("Editor")).unwrap();
    assert_invariants(&old, &new, &diff);
    let xml = doc_xml(&diff);
    assert_eq!(
        xml.matches(r#"<wp:docPr id="1""#).count(),
        1,
        "colliding docPr ids in {xml}"
    );
}

#[test]
fn cross_document_style_and_numbering_definitions_are_imported() {
    let old = doc_with_body(
        r#"<w:p><w:pPr><w:pStyle w:val="OnlyOld"/><w:numPr><w:ilvl w:val="0"/><w:numId w:val="99"/></w:numPr></w:pPr><w:r><w:t>gone</w:t></w:r></w:p><w:p><w:r><w:t>keep</w:t></w:r></w:p>"#,
    );
    let styles =
        String::from_utf8(support::entry(&old.to_bytes().unwrap(), "word/styles.xml")).unwrap();
    let old = replace_part(
        &old,
        "word/styles.xml",
        styles
            .replace(
                "</w:styles>",
                r#"<w:style w:type="paragraph" w:styleId="OnlyOld"><w:name w:val="Only Old"/><w:rPr><w:b/></w:rPr></w:style></w:styles>"#,
            )
            .into_bytes(),
    );
    let nums = String::from_utf8(support::entry(
        &old.to_bytes().unwrap(),
        "word/numbering.xml",
    ))
    .unwrap();
    let old = replace_part(
        &old,
        "word/numbering.xml",
        nums.replace(
            "</w:numbering>",
            r#"<w:num w:numId="99"><w:abstractNumId w:val="1"/></w:num></w:numbering>"#,
        )
        .into_bytes(),
    );
    let new = doc_with_body("<w:p><w:r><w:t>keep</w:t></w:r></w:p>");
    let (diff, _) = compare(&old, &new, &fixed_opts("Editor")).unwrap();
    assert_invariants(&old, &new, &diff);

    let out_bytes = diff.to_bytes().unwrap();
    let out_styles = String::from_utf8(support::entry(&out_bytes, "word/styles.xml")).unwrap();
    let out_nums = String::from_utf8(support::entry(&out_bytes, "word/numbering.xml")).unwrap();
    assert!(
        out_styles.contains(r#"w:styleId="OnlyOld""#),
        "missing OnlyOld style"
    );
    assert!(out_nums.contains(r#"w:numId="99""#), "missing numId 99");
}

#[test]
fn hyperlink_target_and_image_bytes_changes_are_tracked() {
    let link_body =
        r#"<w:p><w:hyperlink r:id="rId9"><w:r><w:t>link</w:t></w:r></w:hyperlink></w:p>"#;
    let old_link = with_link(doc_with_body(link_body), "rId9", "https://old.example/");
    let new_link = with_link(doc_with_body(link_body), "rId9", "https://new.example/");
    let (diff_link, rep_link) = compare(&old_link, &new_link, &fixed_opts("Editor")).unwrap();
    assert_eq!(rep_link.blocks_changed, 1);
    assert_invariants(&old_link, &new_link, &diff_link);
    let rels = String::from_utf8(support::entry(
        &diff_link.to_bytes().unwrap(),
        "word/_rels/document.xml.rels",
    ))
    .unwrap();
    assert!(rels.contains("https://old.example/") && rels.contains("https://new.example/"));

    let img_body = format!("<w:p>{}</w:p>", picture_run(1, "rId9"));
    let old_img = with_image(doc_with_body(&img_body), "rId9", 10);
    let new_img = with_image(doc_with_body(&img_body), "rId9", 20);
    let (diff_img, rep_img) = compare(&old_img, &new_img, &fixed_opts("Editor")).unwrap();
    assert_eq!(rep_img.blocks_changed, 1);
    assert_invariants(&old_img, &new_img, &diff_img);
}

#[test]
fn style_definition_only_change_is_tracked_and_settles() {
    let old = doc_with_body(
        r#"<w:p><w:pPr><w:pStyle w:val="BodyText"/></w:pPr><w:r><w:t>same</w:t></w:r></w:p>"#,
    );
    let styles =
        String::from_utf8(support::entry(&old.to_bytes().unwrap(), "word/styles.xml")).unwrap();
    let changed = styles.replace(r#"w:val="22""#, r#"w:val="40""#);
    assert_ne!(styles, changed);
    let new = replace_part(&old, "word/styles.xml", changed.into_bytes());

    let (diff, report) = compare(&old, &new, &fixed_opts("Editor")).unwrap();
    assert!(
        report.blocks_changed > 0,
        "style defaults change invisible: {report:?}"
    );
    assert!(report.format_changes > 0);
    assert_invariants(&old, &new, &diff);

    let rejected = settled_doc_xml(&diff, false);
    assert!(
        rejected.contains(r#"w:val="22""#),
        "reject did not restore old sz=22: {rejected}"
    );
}

#[test]
fn section_and_paragraph_mark_properties_are_tracked_and_settle() {
    // Paragraph section change
    let old_ps = doc_with_body(
        r#"<w:p><w:pPr><w:sectPr><w:pgSz w:w="10000"/></w:sectPr></w:pPr><w:r><w:t>same</w:t></w:r></w:p>"#,
    );
    let new_ps = doc_with_body(
        r#"<w:p><w:pPr><w:sectPr><w:pgSz w:w="12000"/></w:sectPr></w:pPr><w:r><w:t>same</w:t></w:r></w:p>"#,
    );
    let (diff_ps, rep_ps) = compare(&old_ps, &new_ps, &fixed_opts("Editor")).unwrap();
    assert_eq!(rep_ps.blocks_changed, 1);
    assert_invariants(&old_ps, &new_ps, &diff_ps);
    assert!(settled_doc_xml(&diff_ps, true).contains("12000"));
    assert!(settled_doc_xml(&diff_ps, false).contains("10000"));

    // Body section change
    let old_bs = doc_with_body("<w:p/>");
    let old_bs_xml = doc_xml(&old_bs);
    let new_bs = replace_part(
        &old_bs,
        "word/document.xml",
        old_bs_xml
            .replace(r#"w:w="11906""#, r#"w:w="15000""#)
            .into_bytes(),
    );
    let (diff_bs, rep_bs) = compare(&old_bs, &new_bs, &fixed_opts("Editor")).unwrap();
    assert!(rep_bs.format_changes > 0);
    assert_invariants(&old_bs, &new_bs, &diff_bs);
    assert!(settled_doc_xml(&diff_bs, true).contains("15000"));
    assert!(settled_doc_xml(&diff_bs, false).contains("11906"));

    // Paragraph mark rPr change
    let old_pr = doc_with_body(
        r#"<w:p><w:pPr><w:rPr><w:i/></w:rPr></w:pPr><w:r><w:t>same</w:t></w:r></w:p>"#,
    );
    let new_pr = doc_with_body(
        r#"<w:p><w:pPr><w:rPr><w:b/></w:rPr></w:pPr><w:r><w:t>same</w:t></w:r></w:p>"#,
    );
    let (diff_pr, rep_pr) = compare(&old_pr, &new_pr, &fixed_opts("Editor")).unwrap();
    assert_eq!(rep_pr.blocks_changed, 1);
    assert_invariants(&old_pr, &new_pr, &diff_pr);
    assert!(settled_doc_xml(&diff_pr, true).contains("<w:b/>"));
    assert!(settled_doc_xml(&diff_pr, false).contains("<w:i/>"));

    // Deleted paragraph with sectPr survives Reject
    let old_del_s = doc_with_body(
        r#"<w:p><w:pPr><w:sectPr><w:pgSz w:w="10000"/></w:sectPr></w:pPr><w:r><w:t>gone</w:t></w:r></w:p><w:p><w:r><w:t>keep</w:t></w:r></w:p>"#,
    );
    let new_del_s = doc_with_body(r#"<w:p><w:r><w:t>keep</w:t></w:r></w:p>"#);
    let (diff_ds, _) = compare(&old_del_s, &new_del_s, &fixed_opts("Editor")).unwrap();
    assert_invariants(&old_del_s, &new_del_s, &diff_ds);
    assert!(settled_doc_xml(&diff_ds, false).contains("10000"));
    assert!(!settled_doc_xml(&diff_ds, true).contains("10000"));
}

#[test]
fn table_properties_are_tracked_and_settle() {
    let mk = |tcpr: &str, grid: &str| {
        doc_with_body(&format!(
            r#"<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="{grid}"/></w:tblGrid><w:tr><w:tc><w:tcPr>{tcpr}</w:tcPr><w:p><w:r><w:t>cell</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#
        ))
    };
    let old = mk(r#"<w:shd w:val="clear" w:fill="FF0000"/>"#, "1000");
    let new = mk(r#"<w:shd w:val="clear" w:fill="0000FF"/>"#, "2000");
    let (diff, report) = compare(&old, &new, &fixed_opts("Editor")).unwrap();
    assert_eq!(report.blocks_changed, 1);
    assert!(report.format_changes >= 2);
    assert_invariants(&old, &new, &diff);

    let acc = settled_doc_xml(&diff, true);
    assert!(acc.contains("2000") && acc.contains("0000FF"));
    assert!(!acc.contains("1000") && !acc.contains("FF0000"));

    let rej = settled_doc_xml(&diff, false);
    assert!(rej.contains("1000") && rej.contains("FF0000"));
    assert!(!rej.contains("2000") && !rej.contains("0000FF"));
}

#[test]
fn inline_sdt_insertion_reject_removes_control() {
    let old = doc_with_body("<w:p><w:r><w:t>same</w:t></w:r></w:p>");
    let new = doc_with_body(
        r#"<w:p><w:r><w:t>same</w:t></w:r><w:sdt><w:sdtPr><w:tag w:val="inserted"/></w:sdtPr><w:sdtContent><w:r><w:t>new</w:t></w:r></w:sdtContent></w:sdt></w:p>"#,
    );
    let (diff, _) = compare(&old, &new, &fixed_opts("Editor")).unwrap();
    assert_invariants(&old, &new, &diff);
    let rej = settled_doc_xml(&diff, false);
    assert!(
        !rej.contains("<w:sdt"),
        "rejected insertion left sdt: {rej}"
    );
    let acc = settled_doc_xml(&diff, true);
    assert!(acc.contains("<w:sdt") && acc.contains("new"));
}

#[test]
fn invalid_tracking_date_is_rejected() {
    let d = doc_with_body("<w:p><w:r><w:t>hello</w:t></w:r></w:p>");
    for bad in [
        "",
        "not-a-date",
        "bad & <date> \"quoted\"",
        "2026-13-01T00:00:00Z",
        "2026-02-29T00:00:00Z",
        "2026-06-30 10:00:00Z",
    ] {
        let opts = CompareOptions {
            track: Track {
                author: "Editor".into(),
                date: bad.into(),
            },
        };
        assert!(
            compare(&d, &d, &opts).is_err(),
            "expected invalid date {bad:?} to be rejected"
        );
    }
    // Valid leap-year and offset forms succeed.
    for good in [
        "2024-02-29T23:59:59Z",
        "2026-06-30T10:00:00+02:00",
        "2026-06-30T10:00:00.123Z",
        "2026-06-30T10:00:00",
    ] {
        let opts = CompareOptions {
            track: Track {
                author: "Editor".into(),
                date: good.into(),
            },
        };
        assert!(
            compare(&d, &d, &opts).is_ok(),
            "expected valid date {good:?} to be accepted"
        );
    }
}

fn with_styles(doc: &Document, inner: &str) -> Document {
    const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    replace_part(
        doc,
        "word/styles.xml",
        format!(r#"<w:styles xmlns:w="{W}">{inner}</w:styles>"#).into_bytes(),
    )
}

fn with_numbering(doc: &Document, aid: u32, nid: u32, fmt: &str) -> Document {
    const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    replace_part(
        doc,
        "word/numbering.xml",
        format!(
            r#"<w:numbering xmlns:w="{W}"><w:abstractNum w:abstractNumId="{aid}"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="{fmt}"/><w:lvlText w:val="%1."/></w:lvl></w:abstractNum><w:num w:numId="{nid}"><w:abstractNumId w:val="{aid}"/></w:num></w:numbering>"#
        )
        .into_bytes(),
    )
}

fn without_part(doc: &Document, part: &str) -> Document {
    let mut entries = support::entries(&doc.to_bytes().unwrap());
    entries.retain(|(n, _)| n != part);
    for (n, b) in &mut entries {
        if n == "word/_rels/document.xml.rels" || n == "[Content_Types].xml" {
            let mut s = String::from_utf8(b.clone()).unwrap();
            let needle = if n == "[Content_Types].xml" {
                format!(r#"PartName="/{part}""#)
            } else {
                format!(r#"Target="{}""#, part.strip_prefix("word/").unwrap_or(part))
            };
            while let Some(i) = s.find(&needle) {
                let start = s[..i].rfind('<').unwrap();
                let end = i + s[i..].find('>').unwrap() + 1;
                s.replace_range(start..end, "");
            }
            *b = s.into_bytes();
        }
    }
    let refs: Vec<(&str, &[u8])> = entries
        .iter()
        .map(|(n, b)| (n.as_str(), b.as_slice()))
        .collect();
    Document::from_bytes(support::zip(&refs, false)).unwrap()
}

fn doc_with_note(kind: &str, inner: &str) -> Document {
    const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let (ref_xml, root) = match kind {
        "footnote" => (r#"<w:r><w:footnoteReference w:id="1"/></w:r>"#, "footnotes"),
        "endnote" => (r#"<w:r><w:endnoteReference w:id="1"/></w:r>"#, "endnotes"),
        _ => (
            r#"<w:commentRangeStart w:id="1"/><w:r><w:t>commented</w:t></w:r><w:commentRangeEnd w:id="1"/><w:r><w:commentReference w:id="1"/></w:r>"#,
            "comments",
        ),
    };
    let mut d = doc_with_body(&format!(
        "<w:p>{ref_xml}</w:p><w:p><w:r><w:t>keep</w:t></w:r></w:p>"
    ));
    let part = format!("word/{root}.xml");
    let author = if kind == "comment" {
        r#" w:author="A""#
    } else {
        ""
    };
    let contents = format!(
        r#"<w:{root} xmlns:w="{W}" xmlns:r="{R}"><w:{kind} w:id="1"{author}>{inner}</w:{kind}></w:{root}>"#
    );
    if d.read_part(&part).is_ok() {
        d = replace_part(&d, &part, contents.into_bytes());
    } else {
        d.add_part(
            &part,
            &format!("application/vnd.openxmlformats-officedocument.wordprocessingml.{root}+xml"),
            contents.into_bytes(),
        )
        .unwrap();
    }
    let rel_kind = format!("{R}/{root}");
    if !d
        .relationships("word/document.xml")
        .unwrap()
        .iter()
        .any(|r| r.kind == rel_kind)
    {
        d.add_relationship(
            "word/document.xml",
            &rel_kind,
            nebu_docx::Target::Part(&part),
        )
        .unwrap();
    }
    d
}

fn part_xml(doc: &Document, part: &str) -> String {
    String::from_utf8(doc.read_part(part).unwrap()).unwrap()
}

#[test]
fn style_collision_and_transitive_dependency_remapped() {
    let keep = "<w:p><w:r><w:t>keep</w:t></w:r></w:p>";

    // Direct collision: old style X is italic, new style X is bold.
    let body = format!(
        r#"<w:p><w:pPr><w:pStyle w:val="X"/></w:pPr><w:r><w:t>gone</w:t></w:r></w:p>{keep}"#
    );
    let old = with_styles(
        &doc_with_body(&body),
        r#"<w:style w:type="paragraph" w:styleId="X"><w:name w:val="X"/><w:rPr><w:i/></w:rPr></w:style>"#,
    );
    let new = with_styles(
        &doc_with_body(keep),
        r#"<w:style w:type="paragraph" w:styleId="X"><w:name w:val="X"/><w:rPr><w:b/></w:rPr></w:style>"#,
    );
    let (diff, _) = compare(&old, &new, &fixed_opts("Editor")).unwrap();
    assert_invariants(&old, &new, &diff);

    let mut rej = Document::from_bytes(diff.to_bytes().unwrap()).unwrap();
    settle(&mut rej, false, None).unwrap();
    let rej_styles = part_xml(&rej, "word/styles.xml");
    let rej_doc = doc_xml(&rej);
    assert!(
        rej_styles.contains("<w:i/>") && rej_styles.contains("<w:b/>"),
        "both old italic and new bold styles must coexist: {rej_styles}"
    );
    assert!(
        rej_doc.contains("X_old1"),
        "deleted paragraph must reference remapped old style: {rej_doc}"
    );

    // Transitive collision: OnlyOld -> basedOn Base (old italic vs new bold).
    let body2 = format!(
        r#"<w:p><w:pPr><w:pStyle w:val="OnlyOld"/></w:pPr><w:r><w:t>gone</w:t></w:r></w:p>{keep}"#
    );
    let old2 = with_styles(
        &doc_with_body(&body2),
        r#"<w:style w:type="paragraph" w:styleId="OnlyOld"><w:name w:val="Old"/><w:basedOn w:val="Base"/></w:style><w:style w:type="paragraph" w:styleId="Base"><w:name w:val="Base"/><w:rPr><w:i/></w:rPr></w:style>"#,
    );
    let new2 = with_styles(
        &doc_with_body(keep),
        r#"<w:style w:type="paragraph" w:styleId="Base"><w:name w:val="Base"/><w:rPr><w:b/></w:rPr></w:style>"#,
    );
    let (diff2, _) = compare(&old2, &new2, &fixed_opts("Editor")).unwrap();
    assert_invariants(&old2, &new2, &diff2);

    let mut rej2 = Document::from_bytes(diff2.to_bytes().unwrap()).unwrap();
    settle(&mut rej2, false, None).unwrap();
    let rej2_styles = part_xml(&rej2, "word/styles.xml");
    assert!(
        rej2_styles.contains("<w:i/>") && rej2_styles.contains(r#"w:basedOn w:val="Base_old1""#),
        "OnlyOld must point to remapped italic Base_old1: {rej2_styles}"
    );
}

#[test]
fn numbering_collision_and_multiple_abstract_ids_stay_unique() {
    let keep = "<w:p><w:r><w:t>keep</w:t></w:r></w:p>";

    // Direct numId collision: old 99 is upperRoman, new 99 is lowerLetter.
    let body = format!(
        r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="99"/></w:numPr></w:pPr><w:r><w:t>gone</w:t></w:r></w:p>{keep}"#
    );
    let old = with_numbering(&doc_with_body(&body), 1, 99, "upperRoman");
    let new = with_numbering(&doc_with_body(keep), 1, 99, "lowerLetter");
    let (diff, _) = compare(&old, &new, &fixed_opts("Editor")).unwrap();
    assert_invariants(&old, &new, &diff);

    let mut rej = Document::from_bytes(diff.to_bytes().unwrap()).unwrap();
    settle(&mut rej, false, None).unwrap();
    let nums = part_xml(&rej, "word/numbering.xml");
    assert!(nums.contains("upperRoman") && nums.contains("lowerLetter"));
    assert!(doc_xml(&rej).contains(r#"w:numId w:val="100""#));

    // Multiple imported abstractNumIds: preserve free ID 2, then remap colliding ID 1 to 3 (not 2!).
    let body2 = format!(
        r#"<w:p><w:pPr><w:numPr><w:numId w:val="99"/></w:numPr></w:pPr><w:r><w:t>gone a</w:t></w:r></w:p><w:p><w:pPr><w:numPr><w:numId w:val="98"/></w:numPr></w:pPr><w:r><w:t>gone b</w:t></w:r></w:p>{keep}"#
    );
    let old2_base = with_numbering(&doc_with_body(&body2), 2, 99, "upperRoman");
    let n = part_xml(&old2_base, "word/numbering.xml");
    let extra = r#"<w:abstractNum w:abstractNumId="1"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="upperLetter"/><w:lvlText w:val="%1)"/></w:lvl></w:abstractNum>"#;
    let n = n
        .replace(
            r#"<w:num w:numId="99">"#,
            &format!(r#"{extra}<w:num w:numId="99">"#),
        )
        .replace(
            "</w:numbering>",
            r#"<w:num w:numId="98"><w:abstractNumId w:val="1"/></w:num></w:numbering>"#,
        );
    let old2 = replace_part(&old2_base, "word/numbering.xml", n.into_bytes());
    let new2 = with_numbering(&doc_with_body(keep), 1, 10, "lowerLetter");

    let (diff2, _) = compare(&old2, &new2, &fixed_opts("Editor")).unwrap();
    assert_invariants(&old2, &new2, &diff2);
    let n2 = part_xml(&diff2, "word/numbering.xml");
    assert_eq!(
        n2.matches(r#"w:abstractNumId="2""#).count(),
        1,
        "abstractNumId 2 must appear exactly once: {n2}"
    );
    assert_eq!(
        n2.matches(r#"w:abstractNumId="3""#).count(),
        1,
        "colliding abstractNumId 1 must be remapped to 3: {n2}"
    );
}

#[test]
fn inherited_property_addition_and_toggle_style_settle() {
    let keep = "<w:p><w:r><w:t>keep</w:t></w:r></w:p>";

    // New adds bold in docDefaults; Reject must cancel inherited bold with w:b w:val="0".
    let old = with_styles(&doc_with_body(keep), "");
    let new = with_styles(
        &doc_with_body(keep),
        "<w:docDefaults><w:rPrDefault><w:rPr><w:b/></w:rPr></w:rPrDefault></w:docDefaults>",
    );
    let (diff, rep) = compare(&old, &new, &fixed_opts("Editor")).unwrap();
    assert!(rep.blocks_changed > 0 && rep.format_changes > 0);
    assert_invariants(&old, &new, &diff);
    let acc = settled_doc_xml(&diff, true);
    assert!(!acc.contains("rPrChange") && !acc.contains(r#"w:b w:val="0""#));
    let rej = settled_doc_xml(&diff, false);
    assert!(
        rej.contains(r#"<w:b w:val="0"/>"#),
        "Reject must explicitly cancel newly inherited bold: {rej}"
    );

    // Toggle property: Base has <w:b/>, X basedOn Base also has <w:b/> => effective bold is OFF.
    let body = r#"<w:p><w:pPr><w:pStyle w:val="X"/></w:pPr><w:r><w:t>same</w:t></w:r></w:p>"#;
    let old_t = with_styles(
        &doc_with_body(body),
        r#"<w:style w:type="paragraph" w:styleId="Base"><w:name w:val="Base"/><w:rPr><w:b/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="X"><w:name w:val="X"/><w:basedOn w:val="Base"/><w:rPr><w:b/></w:rPr></w:style>"#,
    );
    let new_t = with_styles(
        &doc_with_body(body),
        r#"<w:style w:type="paragraph" w:styleId="X"><w:name w:val="X"/><w:rPr><w:i/></w:rPr></w:style>"#,
    );
    let (diff_t, _) = compare(&old_t, &new_t, &fixed_opts("Editor")).unwrap();
    assert_invariants(&old_t, &new_t, &diff_t);
    let rej_t = settled_doc_xml(&diff_t, false);
    assert!(
        !rej_t.contains("<w:b/>"),
        "Reject must not turn on bold that was toggled off: {rej_t}"
    );
    assert!(
        rej_t.contains(r#"<w:i w:val="0"/>"#),
        "Reject must cancel newly inherited italic: {rej_t}"
    );
}

#[test]
fn note_and_comment_relationships_are_imported() {
    const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let keep = "<w:p><w:r><w:t>keep</w:t></w:r></w:p>";
    for (kind, root) in [
        ("footnote", "footnotes"),
        ("endnote", "endnotes"),
        ("comment", "comments"),
    ] {
        let mut old = doc_with_note(
            kind,
            r#"<w:p><w:hyperlink r:id="rIdNote"><w:r><w:t>old note link</w:t></w:r></w:hyperlink></w:p>"#,
        );
        let p = format!("word/{root}.xml");
        let rid = old
            .add_relationship(
                &p,
                &format!("{R}/hyperlink"),
                nebu_docx::Target::External("https://old-note.example/"),
            )
            .unwrap();
        old = replace_part(
            &old,
            &p,
            part_xml(&old, &p).replace("rIdNote", &rid).into_bytes(),
        );
        let new = without_part(&doc_with_body(keep), &p);
        let (diff, _) = compare(&old, &new, &fixed_opts("Editor")).unwrap();
        assert_invariants(&old, &new, &diff);

        let mut rej = Document::from_bytes(diff.to_bytes().unwrap()).unwrap();
        settle(&mut rej, false, None).unwrap();
        assert!(
            rej.relationships(&p)
                .unwrap()
                .iter()
                .any(|r| r.target == "https://old-note.example/"),
            "{root} lost its hyperlink relationship on Reject"
        );
    }
}

#[test]
fn numbering_definition_and_note_content_only_changes_are_tracked() {
    // Numbering definition-only change (body paragraph and numId unchanged).
    let body = r#"<w:p><w:pPr><w:numPr><w:numId w:val="99"/></w:numPr></w:pPr><w:r><w:t>same</w:t></w:r></w:p>"#;
    let old_n = with_numbering(&doc_with_body(body), 1, 99, "upperRoman");
    let new_n = with_numbering(&doc_with_body(body), 1, 99, "lowerLetter");
    let (diff_n, rep_n) = compare(&old_n, &new_n, &fixed_opts("Editor")).unwrap();
    assert!(rep_n.blocks_changed > 0 && rep_n.format_changes > 0);
    assert_invariants(&old_n, &new_n, &diff_n);
    let rej_n = settled_doc_xml(&diff_n, false);
    assert!(
        rej_n.contains(r#"w:numId w:val="100""#),
        "Reject must restore old upperRoman numbering: {rej_n}"
    );
    assert!(part_xml(&diff_n, "word/numbering.xml").contains("upperRoman"));

    // Footnote, endnote, and comment content-only changes.
    for kind in ["footnote", "endnote", "comment"] {
        let old = doc_with_note(kind, "<w:p><w:r><w:t>old note</w:t></w:r></w:p>");
        let p = format!("word/{kind}s.xml");
        let new = replace_part(
            &old,
            &p,
            part_xml(&old, &p)
                .replace("old note", "new note")
                .into_bytes(),
        );
        let (diff, rep) = compare(&old, &new, &fixed_opts("Editor")).unwrap();
        assert!(
            rep.blocks_changed > 0,
            "content-only {kind} change was invisible: {rep:?}"
        );
        assert_invariants(&old, &new, &diff);
        let acc = settled_doc_xml(&diff, true);
        let rej = settled_doc_xml(&diff, false);
        assert!(
            acc.contains(r#"w:id="1""#),
            "Accept should reference id 1: {acc}"
        );
        assert!(
            rej.contains(r#"w:id="2""#),
            "Reject should reference imported id 2: {rej}"
        );
        let notes = part_xml(&diff, &p);
        assert!(notes.contains("old note") && notes.contains("new note"));
    }
}

#[test]
fn cross_paragraph_bookmark_ranges_survive_accept_and_reject() {
    // Case A: old starts in P1 and ends after `gone` in P2; new removes P2 and closes in P1.
    let old_a = doc_with_body(
        r#"<w:p><w:bookmarkStart w:id="1" w:name="span"/><w:r><w:t>keep</w:t></w:r></w:p><w:p><w:r><w:t>gone</w:t></w:r><w:bookmarkEnd w:id="1"/></w:p>"#,
    );
    let new_a = doc_with_body(
        r#"<w:p><w:bookmarkStart w:id="1" w:name="span"/><w:r><w:t>keep</w:t></w:r><w:bookmarkEnd w:id="1"/></w:p>"#,
    );
    let (diff_a, _) = compare(&old_a, &new_a, &fixed_opts("Editor")).unwrap();
    assert_invariants(&old_a, &new_a, &diff_a);
    let rej_a = settled_doc_xml(&diff_a, false);
    assert_eq!(rej_a.matches("bookmarkStart").count(), 1);
    assert_eq!(rej_a.matches("bookmarkEnd").count(), 1);
    assert!(
        rej_a.find("bookmarkEnd").unwrap() > rej_a.find("gone").unwrap(),
        "Reject must keep bookmarkEnd after restored second paragraph: {rej_a}"
    );
    let acc_a = settled_doc_xml(&diff_a, true);
    assert_eq!(acc_a.matches("bookmarkStart").count(), 1);
    assert_eq!(acc_a.matches("bookmarkEnd").count(), 1);
    assert!(!acc_a.contains("gone"));

    // Case B: old starts in deleted P1 and ends in surviving P2; new has only P2 without bookmark.
    let old_b = doc_with_body(
        r#"<w:p><w:bookmarkStart w:id="1" w:name="span"/><w:r><w:t>gone</w:t></w:r></w:p><w:p><w:r><w:t>keep</w:t></w:r><w:bookmarkEnd w:id="1"/></w:p>"#,
    );
    let new_b = doc_with_body("<w:p><w:r><w:t>keep</w:t></w:r></w:p>");
    let (diff_b, _) = compare(&old_b, &new_b, &fixed_opts("Editor")).unwrap();
    assert_invariants(&old_b, &new_b, &diff_b);
    let rej_b = settled_doc_xml(&diff_b, false);
    assert_eq!(rej_b.matches("bookmarkStart").count(), 1);
    assert_eq!(rej_b.matches("bookmarkEnd").count(), 1);
    let acc_b = settled_doc_xml(&diff_b, true);
    assert_eq!(acc_b.matches("bookmarkStart").count(), 0);
    assert_eq!(acc_b.matches("bookmarkEnd").count(), 0);
}

#[test]
fn cyclic_internal_part_relationships_do_not_overflow() {
    const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let keep = "<w:p><w:r><w:t>keep</w:t></w:r></w:p>";

    // Self-referential internal part linked from a deleted footnote.
    let mut old_self = doc_with_note(
        "footnote",
        r#"<w:p><w:hyperlink r:id="rIdNote"><w:r><w:t>link</w:t></w:r></w:hyperlink></w:p>"#,
    );
    old_self
        .add_part(
            "word/cycle.xml",
            "application/xml",
            format!(r#"<w:document xmlns:w="{W}"><w:body><w:p/></w:body></w:document>"#)
                .into_bytes(),
        )
        .unwrap();
    old_self
        .add_relationship(
            "word/cycle.xml",
            &format!("{R}/customXml"),
            nebu_docx::Target::Part("word/cycle.xml"),
        )
        .unwrap();
    let rid = old_self
        .add_relationship(
            "word/footnotes.xml",
            &format!("{R}/hyperlink"),
            nebu_docx::Target::Part("word/cycle.xml"),
        )
        .unwrap();
    old_self = replace_part(
        &old_self,
        "word/footnotes.xml",
        part_xml(&old_self, "word/footnotes.xml")
            .replace("rIdNote", &rid)
            .into_bytes(),
    );
    let new_doc = without_part(&doc_with_body(keep), "word/footnotes.xml");

    let (mut diff_self, _) = compare(&old_self, &new_doc, &fixed_opts("Editor")).unwrap();
    assert_invariants(&old_self, &new_doc, &diff_self);
    assert!(diff_self.read_part("word/cycle.xml").is_ok());
    assert!(
        diff_self
            .relationships("word/cycle.xml")
            .unwrap()
            .iter()
            .any(|r| r.target == "cycle.xml"),
        "self-relationship should point to the reused copied part"
    );

    // Mutual 2-part cycle (cycle_a -> cycle_b -> cycle_a).
    let mut old_mutual = doc_with_note(
        "footnote",
        r#"<w:p><w:hyperlink r:id="rIdNote"><w:r><w:t>link</w:t></w:r></w:hyperlink></w:p>"#,
    );
    for p in ["word/cycle_a.xml", "word/cycle_b.xml"] {
        old_mutual
            .add_part(
                p,
                "application/xml",
                format!(r#"<w:document xmlns:w="{W}"><w:body><w:p/></w:body></w:document>"#)
                    .into_bytes(),
            )
            .unwrap();
    }
    old_mutual
        .add_relationship(
            "word/cycle_a.xml",
            &format!("{R}/customXml"),
            nebu_docx::Target::Part("word/cycle_b.xml"),
        )
        .unwrap();
    old_mutual
        .add_relationship(
            "word/cycle_b.xml",
            &format!("{R}/customXml"),
            nebu_docx::Target::Part("word/cycle_a.xml"),
        )
        .unwrap();
    let rid2 = old_mutual
        .add_relationship(
            "word/footnotes.xml",
            &format!("{R}/hyperlink"),
            nebu_docx::Target::Part("word/cycle_a.xml"),
        )
        .unwrap();
    old_mutual = replace_part(
        &old_mutual,
        "word/footnotes.xml",
        part_xml(&old_mutual, "word/footnotes.xml")
            .replace("rIdNote", &rid2)
            .into_bytes(),
    );

    let (diff_mutual, _) = compare(&old_mutual, &new_doc, &fixed_opts("Editor")).unwrap();
    assert_invariants(&old_mutual, &new_doc, &diff_mutual);
    assert!(diff_mutual.read_part("word/cycle_a.xml").is_ok());
    assert!(diff_mutual.read_part("word/cycle_b.xml").is_ok());
}

#[test]
fn imported_noncolliding_default_style_strips_default_flag() {
    let keep = "<w:p><w:r><w:t>keep</w:t></w:r></w:p>";
    let body = format!(
        r#"<w:p><w:pPr><w:pStyle w:val="OnlyOld"/></w:pPr><w:r><w:t>gone</w:t></w:r></w:p>{keep}"#
    );
    let old = with_styles(
        &doc_with_body(&body),
        r#"<w:style w:type="paragraph" w:default="1" w:styleId="OnlyOld"><w:name w:val="OnlyOld"/><w:rPr><w:i/></w:rPr></w:style>"#,
    );
    let new = with_styles(&doc_with_body(keep), "");

    let (diff, _) = compare(&old, &new, &fixed_opts("Editor")).unwrap();
    assert_invariants(&old, &new, &diff);

    let mut acc = Document::from_bytes(diff.to_bytes().unwrap()).unwrap();
    settle(&mut acc, true, None).unwrap();
    let acc_styles = part_xml(&acc, "word/styles.xml");
    assert!(
        acc_styles.contains(r#"w:styleId="OnlyOld""#),
        "imported style should exist in styles.xml: {acc_styles}"
    );
    assert!(
        !acc_styles.contains(r#"w:default="1""#) && !acc_styles.contains(r#"w:default="true""#),
        "imported noncolliding style must not retain w:default on Accept: {acc_styles}"
    );
}

#[test]
fn false_toggle_in_style_hierarchy_preserves_inherited_formatting() {
    let body = r#"<w:p><w:pPr><w:pStyle w:val="X"/></w:pPr><w:r><w:t>same</w:t></w:r></w:p>"#;
    let old = with_styles(
        &doc_with_body(body),
        r#"<w:style w:type="paragraph" w:styleId="Base"><w:name w:val="Base"/><w:rPr><w:b/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="X"><w:name w:val="X"/><w:basedOn w:val="Base"/><w:rPr><w:b w:val="0"/></w:rPr></w:style>"#,
    );
    let new = with_styles(
        &doc_with_body(body),
        r#"<w:style w:type="paragraph" w:styleId="X"><w:name w:val="X"/><w:rPr><w:i/></w:rPr></w:style>"#,
    );

    let (diff, rep) = compare(&old, &new, &fixed_opts("Editor")).unwrap();
    assert!(rep.blocks_changed > 0 && rep.format_changes > 0);
    assert_invariants(&old, &new, &diff);

    let acc = settled_doc_xml(&diff, true);
    assert!(!acc.contains("<w:b/>") && !acc.contains(r#"<w:i w:val="0"/>"#));

    let rej = settled_doc_xml(&diff, false);
    assert!(
        rej.contains("<w:b/>"),
        "Reject must restore inherited bold preserved by false toggle in X: {rej}"
    );
    assert!(
        rej.contains(r#"<w:i w:val="0"/>"#),
        "Reject must cancel newly inherited italic: {rej}"
    );
}

#[test]
fn spacing_cancellation_resets_inherited_line_spacing() {
    let keep = "<w:p><w:r><w:t>keep</w:t></w:r></w:p>";
    let old = with_styles(&doc_with_body(keep), "");
    let new = with_styles(
        &doc_with_body(keep),
        r#"<w:docDefaults><w:pPrDefault><w:pPr><w:spacing w:line="480" w:lineRule="auto"/></w:pPr></w:pPrDefault></w:docDefaults>"#,
    );

    let (diff, rep) = compare(&old, &new, &fixed_opts("Editor")).unwrap();
    assert!(rep.blocks_changed > 0 && rep.format_changes > 0);
    assert_invariants(&old, &new, &diff);

    let acc = settled_doc_xml(&diff, true);
    assert!(
        !acc.contains("w:spacing"),
        "Accept must not leave direct spacing override: {acc}"
    );

    let rej = settled_doc_xml(&diff, false);
    assert!(
        rej.contains(r#"w:line="240""#) && rej.contains(r#"w:lineRule="auto""#),
        "Reject must cancel newly inherited double line spacing: {rej}"
    );
    assert!(
        rej.contains(r#"w:before="0""#) && rej.contains(r#"w:after="0""#),
        "Reject must also reset before/after spacing: {rej}"
    );
}

#[test]
fn bookmark_movement_within_aligned_paragraph_restores_on_reject() {
    // Case A: identical text `one two`, bookmark `span` moves from `one` to `two`.
    let old_a = doc_with_body(
        r#"<w:p><w:bookmarkStart w:id="1" w:name="span"/><w:r><w:t>one</w:t></w:r><w:bookmarkEnd w:id="1"/><w:r><w:t> two</w:t></w:r></w:p>"#,
    );
    let new_a = doc_with_body(
        r#"<w:p><w:r><w:t xml:space="preserve">one </w:t></w:r><w:bookmarkStart w:id="1" w:name="span"/><w:r><w:t>two</w:t></w:r><w:bookmarkEnd w:id="1"/></w:p>"#,
    );
    let (diff_a, rep_a) = compare(&old_a, &new_a, &fixed_opts("Editor")).unwrap();
    assert!(rep_a.blocks_changed > 0);
    assert_invariants(&old_a, &new_a, &diff_a);

    let rej_a = settled_doc_xml(&diff_a, false);
    let rej_start = rej_a.find("bookmarkStart").unwrap();
    let rej_one = rej_a.find(">one<").unwrap();
    let rej_end = rej_a.find("bookmarkEnd").unwrap();
    let rej_two = rej_a.find(">two<").unwrap();
    assert_eq!(rej_a.matches("bookmarkStart").count(), 1);
    assert_eq!(rej_a.matches("bookmarkEnd").count(), 1);
    assert!(
        rej_start < rej_one && rej_one < rej_end && rej_end < rej_two,
        "Reject must restore bookmark around `one`: {rej_a}"
    );

    let acc_a = settled_doc_xml(&diff_a, true);
    let acc_start = acc_a.find("bookmarkStart").unwrap();
    let acc_one = acc_a.find(">one").unwrap();
    let acc_two = acc_a.find(">two<").unwrap();
    let acc_end = acc_a.find("bookmarkEnd").unwrap();
    assert_eq!(acc_a.matches("bookmarkStart").count(), 1);
    assert_eq!(acc_a.matches("bookmarkEnd").count(), 1);
    assert!(
        acc_one < acc_start && acc_start < acc_two && acc_two < acc_end,
        "Accept must keep bookmark around `two`: {acc_a}"
    );

    // Case B: text also edited while bookmark moves from `alpha` to `gamma`.
    let old_b = doc_with_body(
        r#"<w:p><w:bookmarkStart w:id="1" w:name="span"/><w:r><w:t>alpha</w:t></w:r><w:bookmarkEnd w:id="1"/><w:r><w:t xml:space="preserve"> beta gamma</w:t></w:r></w:p>"#,
    );
    let new_b = doc_with_body(
        r#"<w:p><w:r><w:t xml:space="preserve">alpha beta </w:t></w:r><w:bookmarkStart w:id="1" w:name="span"/><w:r><w:t>gamma</w:t></w:r><w:bookmarkEnd w:id="1"/><w:r><w:t xml:space="preserve"> delta</w:t></w:r></w:p>"#,
    );
    let (diff_b, _) = compare(&old_b, &new_b, &fixed_opts("Editor")).unwrap();
    assert_invariants(&old_b, &new_b, &diff_b);

    let rej_b = settled_doc_xml(&diff_b, false);
    assert_eq!(rej_b.matches("bookmarkStart").count(), 1);
    assert_eq!(rej_b.matches("bookmarkEnd").count(), 1);
    assert!(
        rej_b.find("bookmarkStart").unwrap() < rej_b.find(">alpha").unwrap()
            && rej_b.find(">alpha").unwrap() < rej_b.find("bookmarkEnd").unwrap()
            && rej_b.find("bookmarkEnd").unwrap() < rej_b.find("beta").unwrap(),
        "Reject must restore bookmark around `alpha`: {rej_b}"
    );

    let acc_b = settled_doc_xml(&diff_b, true);
    assert_eq!(acc_b.matches("bookmarkStart").count(), 1);
    assert_eq!(acc_b.matches("bookmarkEnd").count(), 1);
    assert!(
        acc_b.find("beta").unwrap() < acc_b.find("bookmarkStart").unwrap()
            && acc_b.find("bookmarkStart").unwrap() < acc_b.find(">gamma").unwrap()
            && acc_b.find(">gamma").unwrap() < acc_b.find("bookmarkEnd").unwrap()
            && acc_b.find("bookmarkEnd").unwrap() < acc_b.find("delta").unwrap(),
        "Accept must keep bookmark around `gamma`: {acc_b}"
    );
}
