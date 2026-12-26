//! Integration tests for content-control protection, TOML packs, and
//! atomic `apply` / `fill_fields` operations.

use crate::support;

use std::path::Path;

use nebu_docx::content::{Block as ContentBlock, Inline as ContentInline};
use nebu_docx::ops::{self, ApplyFile, ApplyOptions, NoTypst};
use nebu_docx::pack::Pack;
use nebu_docx::revise::{self, ReplaceOptions};
use nebu_docx::{
    Document, Error, Locator, Place, ProtectionOptions, Revisions, TextOptions, Track,
    WriteOptions, ns,
};

fn sample_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples")
}

fn open_sample() -> Document {
    Document::open(sample_dir().join("report-template.docx")).unwrap()
}

fn append_body_xml(doc: &mut Document, xml: &str) {
    let main = doc.main_part().to_string();
    let tree = doc.xml(&main).unwrap();
    let body = tree
        .child(tree.root_element(), Some(ns::W), "body")
        .unwrap()
        .unwrap();
    let sect = tree.child(body, Some(ns::W), "sectPr").unwrap();
    let nodes = tree.parse_fragment(xml, &[("w", ns::W)]).unwrap();
    for n in nodes {
        if let Some(s) = sect {
            tree.insert_before(s, n).unwrap();
        } else {
            tree.append(body, n).unwrap();
        }
    }
}

fn plain_text(doc: &mut Document, revisions: Revisions) -> String {
    let opts = TextOptions {
        revisions,
        headers_footers: true,
        notes: true,
        comments: false,
        text_boxes: true,
    };
    doc.views().unwrap().text(&opts)
}

#[test]
fn siglum_content_controls_are_protected_by_default_without_pack() {
    let mut doc = open_sample();
    append_body_xml(
        &mut doc,
        concat!(
            r#"<w:p><w:r><w:t>Before </w:t></w:r>"#,
            r#"<w:sdt><w:sdtPr><w:tag w:val="siglum:cite:lark2025"/></w:sdtPr>"#,
            r#"<w:sdtContent><w:r><w:t>(Lark, 2025)</w:t></w:r></w:sdtContent></w:sdt>"#,
            r#"<w:r><w:t> after.</w:t></w:r></w:p>"#,
            r#"<w:sdt><w:sdtPr><w:tag w:val="siglum:bibliography"/></w:sdtPr>"#,
            r#"<w:sdtContent><w:p><w:r><w:t>Lark, A. (2025). Marsh survey.</w:t></w:r></w:p></w:sdtContent></w:sdt>"#,
        ),
    );
    let before_bytes = doc.to_bytes().unwrap();

    // 1. Replacing the paragraph containing siglum:cite:lark2025 is refused and leaves bytes untouched.
    let cite_node = doc
        .views()
        .unwrap()
        .locate(&Locator::text("Lark, 2025").unwrap())
        .unwrap()
        .node;
    let replacement = vec![ContentBlock::Paragraph {
        style: None,
        align: None,
        content: vec![ContentInline::text("Replaced.")],
    }];
    let err = doc
        .insert(
            Place::Replace(cite_node),
            &replacement,
            &WriteOptions::default(),
        )
        .unwrap_err();
    match err {
        Error::Protected { tag } => assert_eq!(tag, "siglum:cite:lark2025"),
        other => panic!("expected Error::Protected, got {other:?}"),
    }
    assert_eq!(doc.to_bytes().unwrap(), before_bytes);

    // 2. Deleting the siglum:bibliography block is refused and leaves bytes untouched.
    let bib_node = doc
        .views()
        .unwrap()
        .locate(&Locator::text("Marsh survey").unwrap())
        .unwrap()
        .node;
    let err = doc
        .insert(Place::Replace(bib_node), &[], &WriteOptions::default())
        .unwrap_err();
    match err {
        Error::Protected { tag } => assert_eq!(tag, "siglum:bibliography"),
        other => panic!("expected Error::Protected, got {other:?}"),
    }
    assert_eq!(doc.to_bytes().unwrap(), before_bytes);

    // 3. replace_text touching text inside siglum:cite: or siglum:bibliography is refused with tag name.
    let bib_para = doc
        .views()
        .unwrap()
        .paragraphs()
        .iter()
        .find(|p| p.text.contains("Marsh survey"))
        .unwrap()
        .node;
    let err = revise::replace_in_paragraph(&mut doc, bib_para, "Marsh", "Fen", None).unwrap_err();
    match err {
        Error::Protected { tag } => assert_eq!(tag, "siglum:bibliography"),
        other => panic!("expected Error::Protected, got {other:?}"),
    }
    assert_eq!(doc.to_bytes().unwrap(), before_bytes);

    // 4. Inserting inside siglum:bibliography (before its inner paragraph) is refused.
    let err = doc
        .insert(
            Place::Before(bib_para),
            &replacement,
            &WriteOptions::default(),
        )
        .unwrap_err();
    assert!(matches!(err, Error::Protected { ref tag } if tag == "siglum:bibliography"));
    assert_eq!(doc.to_bytes().unwrap(), before_bytes);

    // 5. Inserting as a sibling *after* siglum:bibliography succeeds (does not touch it).
    let sibling_p = vec![ContentBlock::Paragraph {
        style: None,
        align: None,
        content: vec![ContentInline::text("Appendix note.")],
    }];
    doc.insert(Place::After(bib_node), &sibling_p, &WriteOptions::default())
        .unwrap();
    assert!(plain_text(&mut doc, Revisions::Accepted).contains("Appendix note."));

    // 6. With allow_protected = true, replacing and editing protected controls succeeds.
    let allow_opts = WriteOptions {
        allow_protected: true,
        ..WriteOptions::default()
    };
    doc.insert(Place::Replace(cite_node), &replacement, &allow_opts)
        .unwrap();
    let r_opts = ReplaceOptions {
        allow_protected: true,
        protected_prefixes: Vec::new(),
    };
    let n = revise::replace_in_paragraph_with_options(
        &mut doc, bib_para, "Marsh", "Fen", None, &r_opts,
    )
    .unwrap();
    assert_eq!(n, 1);
    let txt = plain_text(&mut doc, Revisions::Accepted);
    assert!(txt.contains("Replaced."));
    assert!(txt.contains("Fen survey."));
    assert_eq!(
        support::xsd::validate_docx(&doc.to_bytes().unwrap()),
        Vec::<String>::new()
    );
}

#[test]
fn sample_pack_validates_against_sample_template() {
    let pack = Pack::from_file(sample_dir().join("report.pack.toml")).unwrap();
    assert_eq!(pack.pack.name, "report");
    assert_eq!(pack.pack.language, "en-GB");

    let mut doc = open_sample();
    pack.verify_template(&doc, Some(&sample_dir().join("report-template.docx")))
        .unwrap();
    pack.check_required_kinds(&mut doc).unwrap();

    let styles = doc.views().unwrap().styles().clone();
    let roles = pack.resolve_roles(&styles).unwrap();
    assert_eq!(roles.get(nebu_docx::Role::Body), Some("Body Text"));
    assert_eq!(roles.get(nebu_docx::Role::Table), Some("Report Table"));
    assert_eq!(roles.get(nebu_docx::Role::Heading(1)), Some("heading 1"));

    // Template initially has unfilled placeholders and example text.
    let findings = pack.run_checks(&mut doc).unwrap();
    assert!(
        findings
            .iter()
            .any(|f| f.kind == "placeholder" && f.matched == "{{author}}")
    );
    assert!(
        findings
            .iter()
            .any(|f| f.kind == "placeholder" && f.matched == "{{results}}")
    );
    assert!(findings.iter().any(|f| f.kind == "example_text"));

    // Numbers formatting helpers.
    assert_eq!(pack.numbers.format_number(1234.567, None), "1,234.57");
    assert_eq!(pack.numbers.format_number(f64::NAN, None), "—");
    assert_eq!(
        pack.numbers.format_interval(1.2, 3.4, Some(1)),
        "1.2 to 3.4"
    );
    assert_eq!(pack.numbers.format_p_value(0.0002), "< 0.001");
    assert_eq!(pack.numbers.format_p_value(0.042), "0.042");
}

#[test]
fn pack_rejects_sha256_mismatch_missing_required_kind_and_path_traversal() {
    let bad_hash = r#"
[pack]
name = "test"
version = "0.1.0"

[[template]]
id = "t"
file = "report-template.docx"
sha256 = "0000000000000000000000000000000000000000000000000000000000000000"
"#;
    let pack = Pack::from_str_toml(bad_hash).unwrap();
    let doc = open_sample();
    let err = pack
        .verify_template(&doc, Some(Path::new("report-template.docx")))
        .unwrap_err()
        .to_string();
    assert!(err.contains("SHA-256 mismatch"), "{err}");
    assert!(err.contains("0000000000"), "{err}");
    assert!(err.contains(&doc.sha256()), "{err}");

    let missing_kind = r#"
[pack]
name = "test"
version = "0.1.0"

[[kind]]
name = "executive_summary"
pattern = "^EXECUTIVE SUMMARY$"
required = true
"#;
    let pack = Pack::from_str_toml(missing_kind).unwrap();
    let mut doc = open_sample();
    let err = pack.check_required_kinds(&mut doc).unwrap_err().to_string();
    assert!(err.contains("executive_summary"), "{err}");

    let bad_blocks = r#"
[pack]
name = "test"
version = "0.1.0"

[blocks]
file = "../escape.typ"
"#;
    let err = Pack::from_str_toml(bad_blocks).unwrap_err().to_string();
    assert!(err.contains("must stay within the pack directory"), "{err}");
}

#[test]
fn pack_resolves_style_patterns_and_list_numbering_pairs() {
    let toml = r#"
[pack]
name = "pattern-test"
version = "0.1.0"

[styles]
body = { match = "^Body" }
default_table_style = { match = "Report" }
list_bullet = { paragraph = "List Bullet", numbering = "No List" }

[styles.headings]
1 = "Überschrift 1"
"#;
    let pack = Pack::from_str_toml(toml).unwrap();
    let mut doc = open_sample();
    let styles = doc.views().unwrap().styles().clone();
    let roles = pack.resolve_roles(&styles).unwrap();
    assert_eq!(roles.get(nebu_docx::Role::Body), Some("Body Text"));
    assert_eq!(roles.get(nebu_docx::Role::Table), Some("Report Table"));
    assert_eq!(roles.get(nebu_docx::Role::Heading(1)), Some("heading 1"));
    assert_eq!(roles.get(nebu_docx::Role::ListBullet), Some("List Bullet"));
}

#[test]
fn pack_extra_protect_prefix_and_protected_kind_refuse_edits() {
    let toml = r#"
[pack]
name = "protect-test"
version = "0.1.0"

[protect]
prefixes = ["custom:lock:"]

[[kind]]
name = "title_block"
style = "Title"
protect = true
"#;
    let pack = Pack::from_str_toml(toml).unwrap();
    let mut doc = open_sample();
    append_body_xml(
        &mut doc,
        r#"<w:sdt><w:sdtPr><w:tag w:val="custom:lock:1"/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>Locked note.</w:t></w:r></w:p></w:sdtContent></w:sdt>"#,
    );

    // Editing Title block via apply is refused because kind.protect = true.
    let ops_json = r#"{
        "author": "Reviewer",
        "operations": [
            {"op": "delete", "target": {"text": "Breeding bird survey"}}
        ]
    }"#;
    let spec: ApplyFile = serde_json::from_str(ops_json).unwrap();
    let err = ops::apply(
        &mut doc,
        &spec,
        &ApplyOptions {
            base_dir: None,
            pack: Some(&pack),
            typst: &NoTypst,
        },
    )
    .unwrap_err();
    assert!(matches!(err, Error::Protected { ref tag } if tag == "kind:title_block"));

    // Editing custom:lock:1 via apply is refused because [protect].prefixes includes custom:lock:.
    let ops_json2 = r#"{
        "author": "Reviewer",
        "operations": [
            {"op": "delete", "target": {"text": "Locked note."}}
        ]
    }"#;
    let spec2: ApplyFile = serde_json::from_str(ops_json2).unwrap();
    let err2 = ops::apply(
        &mut doc,
        &spec2,
        &ApplyOptions {
            base_dir: None,
            pack: Some(&pack),
            typst: &NoTypst,
        },
    )
    .unwrap_err();
    assert!(matches!(err2, Error::Protected { ref tag } if tag == "custom:lock:1"));
}

#[test]
fn apply_runs_all_operations_and_validates_xsd() {
    let mut doc = open_sample();
    // Seed with samples/survey.json at {{results}} so we have a table (tab-sites),
    // a figure (fig-wren), captions, and cross-references.
    let survey_bytes = std::fs::read(sample_dir().join("survey.json")).unwrap();
    let survey = nebu_docx::Content::from_json(&survey_bytes).unwrap();
    let slot = doc
        .views()
        .unwrap()
        .locate(&Locator::placeholder("results").unwrap())
        .unwrap()
        .node;
    let w_opts = WriteOptions::for_content(&survey, Some(sample_dir()));
    doc.insert(Place::Replace(slot), &survey.blocks, &w_opts)
        .unwrap();

    let footer_before = doc.read_part("word/footer1.xml").unwrap();
    let sha = doc.sha256();

    let ops_json = format!(
        r#"{{
  "author": "Analyst",
  "track": true,
  "sha256": "{sha}",
  "operations": [
    {{"op": "set_cells", "target": {{"label": "tab-sites"}}, "table": {{
      "rows": [
        ["Site", "Visits", "Pairs"],
        ["North", "15", "41.5"],
        ["East", "9", "35.0"],
        ["South and west", "ignored-merged", "82.0"]
      ]
    }}}},
    {{"op": "set_caption", "target": {{"label": "fig-wren"}}, "caption": "Wren at north transect, 2026"}},
    {{"op": "replace_image", "target": {{"label": "fig-wren"}}, "file": "wren.png"}},
    {{"op": "replace_text", "target": {{"bookmark": "summary"}}, "find": "goes here", "with": "is complete"}},
    {{"op": "insert", "after": {{"heading": "Methods"}}, "content": {{"text": "Counts were recorded at dawn."}}}},
    {{"op": "replace", "target": {{"text": "Describe the survey sites"}}, "content": {{"text": "Four marsh sites were surveyed."}}}},
    {{"op": "delete", "target": {{"text": "Count singing males as pairs"}}}},
    {{"op": "update_fields"}}
  ]
}}"#
    );
    let spec: ApplyFile = serde_json::from_str(&ops_json).unwrap();
    let report = ops::apply(
        &mut doc,
        &spec,
        &ApplyOptions {
            base_dir: Some(&sample_dir()),
            pack: None,
            typst: &NoTypst,
        },
    )
    .unwrap();

    // set_cells changed only the 3 differing non-merged cells ("15", "35.0", "82.0") and skipped the merged cell (3, 1).
    assert_eq!(report.operations[0].op, "set_cells");
    assert_eq!(report.operations[0].changed, 3);
    assert_eq!(report.operations[0].skipped.len(), 1);
    assert_eq!(report.operations[0].skipped[0].row, 3);
    assert_eq!(report.operations[0].skipped[0].col, 1);
    assert!(report.operations[0].skipped[0].reason.contains("merged"));

    // Untouched footer part kept its exact bytes.
    assert_eq!(doc.read_part("word/footer1.xml").unwrap(), footer_before);

    let accepted = plain_text(&mut doc, Revisions::Accepted);
    assert!(accepted.contains("North\t15\t41.5"), "{accepted}");
    assert!(accepted.contains("East\t9\t35.0"), "{accepted}");
    assert!(
        accepted.contains("Wren at north transect, 2026"),
        "{accepted}"
    );
    assert!(accepted.contains("The summary is complete."), "{accepted}");
    assert!(
        accepted.contains("Counts were recorded at dawn."),
        "{accepted}"
    );
    assert!(
        accepted.contains("Four marsh sites were surveyed."),
        "{accepted}"
    );
    assert!(
        !accepted.contains("Count singing males as pairs"),
        "{accepted}"
    );

    // Rejected revisions restore the original text!
    let rejected = plain_text(&mut doc, Revisions::Rejected);
    assert!(rejected.contains("North\t12\t41.5"), "{rejected}");
    assert!(rejected.contains("The summary goes here."), "{rejected}");
    assert!(
        rejected.contains("Count singing males as pairs"),
        "{rejected}"
    );

    // Valid against ECMA-376 XSD!
    let out_bytes = doc.to_bytes().unwrap();
    assert_eq!(
        support::xsd::validate_docx(&out_bytes),
        Vec::<String>::new()
    );
}

#[test]
fn apply_enforces_sha256_for_index_ids_and_atomic_rollback_on_failure() {
    let mut doc = open_sample();
    let before = doc.to_bytes().unwrap();

    // 1. #index without sha256 is refused.
    let no_sha: ApplyFile = serde_json::from_str(
        r##"{"author": "A", "operations": [{"op": "delete", "target": {"block": "#3"}}]}"##,
    )
    .unwrap();
    let err = ops::apply(
        &mut doc,
        &no_sha,
        &ApplyOptions {
            base_dir: None,
            pack: None,
            typst: &NoTypst,
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("sha256"), "{err}");
    assert_eq!(doc.to_bytes().unwrap(), before);

    // 2. Atomic rollback: first op succeeds, second op fails (missing target) -> NOTHING changes!
    let partial_fail: ApplyFile = serde_json::from_str(
        r#"{
            "author": "A",
            "operations": [
                {"op": "replace_text", "target": {"bookmark": "summary"}, "find": "goes here", "with": "changed"},
                {"op": "delete", "target": {"heading": "Nonexistent Heading"}}
            ]
        }"#,
    )
    .unwrap();
    assert!(
        ops::apply(
            &mut doc,
            &partial_fail,
            &ApplyOptions {
                base_dir: None,
                pack: None,
                typst: &NoTypst,
            },
        )
        .is_err()
    );
    assert_eq!(doc.to_bytes().unwrap(), before);

    // 3. Foreign pending revision refusal rolls back earlier operations.
    let summary_para = doc
        .views()
        .unwrap()
        .locate(&Locator::bookmark("summary").unwrap())
        .unwrap()
        .node;
    revise::replace_in_paragraph(
        &mut doc,
        summary_para,
        "goes here",
        "pending edit",
        Some(&Track::now("Alice")),
    )
    .unwrap();
    let with_alice = doc.to_bytes().unwrap();

    let foreign_fail: ApplyFile = serde_json::from_str(
        r#"{
            "author": "Bob",
            "operations": [
                {"op": "insert", "end": true, "content": {"text": "Should roll back."}},
                {"op": "delete", "target": {"bookmark": "summary"}}
            ]
        }"#,
    )
    .unwrap();
    let err = ops::apply(
        &mut doc,
        &foreign_fail,
        &ApplyOptions {
            base_dir: None,
            pack: None,
            typst: &NoTypst,
        },
    )
    .unwrap_err();
    assert!(matches!(err, Error::ForeignRevision { ref authors } if authors == &["Alice"]));
    assert_eq!(doc.to_bytes().unwrap(), with_alice);
}

#[test]
fn fill_fields_enforces_protected_pack_kinds() {
    let mut doc = open_sample();
    let pack = Pack::from_str_toml(
        r#"
[pack]
name = "prot-fill"
version = "0.1.0"

[[kind]]
name = "locked_author"
pattern = '\{\{author\}\}'
protect = true

[fields.author]
placeholder = "{{author}}"
parts = ["body"]
"#,
    )
    .unwrap();
    let before = doc.to_bytes().unwrap();

    let err = ops::fill_fields(
        &mut doc,
        &[("author".into(), "Blocked".into())],
        Some(&pack),
        None,
        false,
    )
    .unwrap_err();
    match err {
        Error::Protected { tag } => assert_eq!(tag, "kind:locked_author"),
        other => panic!("expected Error::Protected, got {other:?}"),
    }
    assert_eq!(doc.to_bytes().unwrap(), before);

    // Succeeds when allow_protected is true.
    let n = ops::fill_fields(
        &mut doc,
        &[("author".into(), "Allowed".into())],
        Some(&pack),
        None,
        true,
    )
    .unwrap();
    assert_eq!(n, 1);
    let text = plain_text(&mut doc, Revisions::Accepted);
    assert!(text.contains("Allowed"), "{text}");
}

#[test]
fn update_fields_skips_fields_inside_protected_controls() {
    let mut doc = open_sample();
    append_body_xml(
        &mut doc,
        concat!(
            r#"<w:sdt><w:sdtPr><w:tag w:val="siglum:bibliography"/></w:sdtPr>"#,
            r#"<w:sdtContent><w:p>"#,
            r#"<w:fldSimple w:instr=" SEQ Protected \* ARABIC "><w:r><w:t>999</w:t></w:r></w:fldSimple>"#,
            r#"</w:p></w:sdtContent></w:sdt>"#,
        ),
    );
    let before = doc.to_bytes().unwrap();

    // Direct Document::update_fields skips the protected field and leaves bytes unchanged.
    assert_eq!(doc.update_fields().unwrap(), 0);
    assert_eq!(doc.to_bytes().unwrap(), before);
    assert!(plain_text(&mut doc, Revisions::Accepted).contains("999"));

    // apply with default protection also leaves it unchanged.
    let op: ApplyFile =
        serde_json::from_str(r#"{"track": false, "operations": [{"op": "update_fields"}]}"#)
            .unwrap();
    let rep = ops::apply(
        &mut doc,
        &op,
        &ApplyOptions {
            base_dir: None,
            pack: None,
            typst: &NoTypst,
        },
    )
    .unwrap();
    assert_eq!(rep.operations[0].changed, 0);
    assert_eq!(doc.to_bytes().unwrap(), before);

    // apply with allow_protected: true updates the field to 1.
    let op_allow: ApplyFile = serde_json::from_str(
        r#"{"track": false, "allow_protected": true, "operations": [{"op": "update_fields"}]}"#,
    )
    .unwrap();
    let rep_allow = ops::apply(
        &mut doc,
        &op_allow,
        &ApplyOptions {
            base_dir: None,
            pack: None,
            typst: &NoTypst,
        },
    )
    .unwrap();
    assert_eq!(rep_allow.operations[0].changed, 1);
    let text = plain_text(&mut doc, Revisions::Accepted);
    assert!(!text.contains("999"), "{text}");
    assert_eq!(
        support::xsd::validate_docx(&doc.to_bytes().unwrap()),
        Vec::<String>::new()
    );
}

#[test]
fn apply_refuses_deleting_nested_sectpr_and_middle_field_paragraph() {
    // 1. Block control holding a nested paragraph with w:sectPr.
    let mut doc = open_sample();
    append_body_xml(
        &mut doc,
        concat!(
            r#"<w:sdt><w:sdtContent>"#,
            r#"<w:p><w:pPr><w:sectPr/></w:pPr><w:r><w:t>Section break inside sdt</w:t></w:r></w:p>"#,
            r#"</w:sdtContent></w:sdt>"#,
        ),
    );
    let before = doc.to_bytes().unwrap();

    for track in [false, true] {
        let json = format!(
            r#"{{"author": "A", "track": {track}, "operations": [{{"op": "delete", "target": {{"text": "Section break inside sdt"}}}}]}}"#
        );
        let apply_file: ApplyFile = serde_json::from_str(&json).unwrap();
        let err = ops::apply(
            &mut doc,
            &apply_file,
            &ApplyOptions {
                base_dir: None,
                pack: None,
                typst: &NoTypst,
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("section break"), "{err}");
        assert_eq!(doc.to_bytes().unwrap(), before);
    }

    // 2. Middle paragraph of a three-paragraph complex field.
    let mut doc2 = open_sample();
    append_body_xml(
        &mut doc2,
        concat!(
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r>"#,
            r#"<w:r><w:instrText xml:space="preserve"> QUOTE "a" </w:instrText></w:r>"#,
            r#"<w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>Field start</w:t></w:r></w:p>"#,
            r#"<w:p><w:r><w:t>Middle field paragraph</w:t></w:r></w:p>"#,
            r#"<w:p><w:r><w:t>Field end</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
        ),
    );
    let before2 = doc2.to_bytes().unwrap();

    for op_json in [
        r#"{"track": false, "operations": [{"op": "delete", "target": {"text": "Middle field paragraph"}}]}"#,
        r#"{"track": false, "operations": [{"op": "replace", "target": {"text": "Middle field paragraph"}, "content": {"text": "New"}}]}"#,
    ] {
        let apply_file: ApplyFile = serde_json::from_str(op_json).unwrap();
        let err = ops::apply(
            &mut doc2,
            &apply_file,
            &ApplyOptions {
                base_dir: None,
                pack: None,
                typst: &NoTypst,
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("field"), "{err}");
        assert_eq!(doc2.to_bytes().unwrap(), before2);
    }
}

#[test]
fn document_replace_image_enforces_default_protection() {
    let mut doc = open_sample();
    let survey_bytes = std::fs::read(sample_dir().join("survey.json")).unwrap();
    let survey = nebu_docx::Content::from_json(&survey_bytes).unwrap();
    let slot = doc
        .views()
        .unwrap()
        .locate(&Locator::placeholder("results").unwrap())
        .unwrap()
        .node;
    let w_opts = WriteOptions::for_content(&survey, Some(sample_dir()));
    doc.insert(Place::Replace(slot), &survey.blocks, &w_opts)
        .unwrap();

    let (img_part, fig_node) = {
        let views = doc.views().unwrap();
        let block = views.locate(&Locator::label("fig-wren").unwrap()).unwrap();
        let idx = block
            .content
            .iter()
            .find_map(|inl| match inl {
                nebu_docx::Inline::Drawing { image, .. } => *image,
                _ => None,
            })
            .expect("figure drawing");
        let part = views.images()[idx].part.clone().expect("embedded part");
        (part, block.node)
    };
    let png_bytes = doc.read_part(&img_part).unwrap();

    // Wrap the figure's drawing run inside a protected inline content control.
    {
        let main = doc.main_part().to_string();
        let tree = doc.xml(&main).unwrap();
        let drawing_run = tree
            .elements(fig_node)
            .unwrap()
            .find(|&n| tree.is(n, Some(ns::W), "r").unwrap())
            .expect("drawing run");
        let sdt = tree
            .parse_fragment(
                r#"<w:sdt><w:sdtPr><w:tag w:val="siglum:cite:image"/></w:sdtPr><w:sdtContent/></w:sdt>"#,
                &[("w", ns::W)],
            )
            .unwrap()[0];
        let content = tree.child(sdt, Some(ns::W), "sdtContent").unwrap().unwrap();
        tree.insert_before(drawing_run, sdt).unwrap();
        tree.detach(drawing_run).unwrap();
        tree.append(content, drawing_run).unwrap();
    }
    let before = doc.to_bytes().unwrap();

    // Direct Document::replace_image refuses by default.
    let err = doc.replace_image(&img_part, png_bytes.clone()).unwrap_err();
    match err {
        Error::Protected { tag } => assert_eq!(tag, "siglum:cite:image"),
        other => panic!("expected Error::Protected, got {other:?}"),
    }
    assert_eq!(doc.to_bytes().unwrap(), before);

    // Explicit allow_protected succeeds.
    doc.replace_image_with_options(
        &img_part,
        png_bytes,
        &ProtectionOptions {
            allow_protected: true,
            protected_prefixes: Vec::new(),
        },
    )
    .unwrap();
}

#[test]
fn set_caption_only_replaces_text_after_seq_field() {
    let mut doc = open_sample();
    append_body_xml(
        &mut doc,
        concat!(
            r#"<w:p>"#,
            r#"<w:r><w:t xml:space="preserve">Figure </w:t></w:r>"#,
            r#"<w:fldSimple w:instr=" SEQ Figure \* ARABIC "><w:r><w:t>1</w:t></w:r></w:fldSimple>"#,
            r#"<w:r><w:t>: Figure</w:t></w:r>"#,
            r#"</w:p>"#,
        ),
    );
    let apply_file: ApplyFile = serde_json::from_str(
        r#"{
            "author": "Editor",
            "track": true,
            "operations": [
                {"op": "set_caption", "target": {"text": "Figure 1: Figure"}, "caption": "Updated"}
            ]
        }"#,
    )
    .unwrap();
    let rep = ops::apply(
        &mut doc,
        &apply_file,
        &ApplyOptions {
            base_dir: None,
            pack: None,
            typst: &NoTypst,
        },
    )
    .unwrap();
    assert_eq!(rep.operations[0].changed, 1);

    let accepted = plain_text(&mut doc, Revisions::Accepted);
    assert!(accepted.contains("Figure 1: Updated"), "{accepted}");
    assert!(!accepted.contains("Updated 1: Updated"), "{accepted}");
    assert_eq!(
        support::xsd::validate_docx(&doc.to_bytes().unwrap()),
        Vec::<String>::new()
    );
}

#[test]
fn fill_fields_preserves_regex_anchors_per_paragraph() {
    let mut doc = open_sample();
    append_body_xml(
        &mut doc,
        concat!(
            r#"<w:p><w:r><w:t>NAME</w:t></w:r></w:p>"#,
            r#"<w:p><w:r><w:t>SURNAME</w:t></w:r></w:p>"#,
        ),
    );
    let pack = Pack::from_str_toml(
        r#"
[pack]
name = "anchored"
version = "0.1.0"

[fields.author]
pattern = '^NAME$'
parts = ["body"]
"#,
    )
    .unwrap();

    let count = ops::fill_fields(
        &mut doc,
        &[("author".into(), "VALUE".into())],
        Some(&pack),
        None,
        false,
    )
    .unwrap();
    assert_eq!(count, 1);

    let text = plain_text(&mut doc, Revisions::Accepted);
    assert!(text.lines().any(|l| l == "VALUE"), "{text}");
    assert!(text.lines().any(|l| l == "SURNAME"), "{text}");
    assert!(!text.contains("SURVALUE"), "{text}");
    assert_eq!(
        support::xsd::validate_docx(&doc.to_bytes().unwrap()),
        Vec::<String>::new()
    );
}

#[cfg(unix)]
#[test]
fn pack_blocks_file_refuses_symlinks_escaping_pack_dir() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let pack_dir = dir.path().join("pack");
    std::fs::create_dir_all(pack_dir.join("sub")).unwrap();
    let outside = dir.path().join("outside.typ");
    std::fs::write(&outside, "secret").unwrap();
    let inside = pack_dir.join("sub/inside.typ");
    std::fs::write(&inside, "safe").unwrap();

    symlink(&outside, pack_dir.join("escape.typ")).unwrap();
    symlink(&inside, pack_dir.join("ok.typ")).unwrap();

    let bad_toml = pack_dir.join("bad.pack.toml");
    std::fs::write(
        &bad_toml,
        "[pack]\nname = \"bad\"\nversion = \"0.1.0\"\n\n[blocks]\nfile = \"escape.typ\"\n",
    )
    .unwrap();
    let err = Pack::from_file(&bad_toml).unwrap_err().to_string();
    assert!(err.contains("escapes the pack directory"), "{err}");

    let good_toml = pack_dir.join("good.pack.toml");
    std::fs::write(
        &good_toml,
        "[pack]\nname = \"good\"\nversion = \"0.1.0\"\n\n[blocks]\nfile = \"ok.typ\"\n",
    )
    .unwrap();
    let pack = Pack::from_file(&good_toml).unwrap();
    let resolved = pack.blocks_file().unwrap().unwrap();
    assert_eq!(resolved, std::fs::canonicalize(&inside).unwrap());
}

#[test]
fn pack_kind_heading_and_fill_participate_in_locate_and_checks() {
    let mut doc = open_sample();
    let pack = Pack::from_file(sample_dir().join("report.pack.toml")).unwrap();

    // 1. kind.heading = true lets {"heading": "Breeding bird survey"} match the Title block.
    let apply_heading: ApplyFile = serde_json::from_str(
        r#"{
            "track": false,
            "operations": [
                {"op": "insert", "after": {"heading": "Breeding bird survey"}, "content": {"text": "Inserted after title."}}
            ]
        }"#,
    )
    .unwrap();
    let rep = ops::apply(
        &mut doc,
        &apply_heading,
        &ApplyOptions {
            base_dir: None,
            pack: Some(&pack),
            typst: &NoTypst,
        },
    )
    .unwrap();
    assert_eq!(rep.operations[0].changed, 1);
    let text = plain_text(&mut doc, Revisions::Accepted);
    assert!(text.contains("Inserted after title."), "{text}");

    // 2. kind.fill = true participates in run_checks and placeholder slot location.
    let mut doc2 = open_sample();
    append_body_xml(&mut doc2, r#"<w:p><w:r><w:t>[SUMMARY]</w:t></w:r></w:p>"#);
    let custom_pack = Pack::from_str_toml(
        r#"
[pack]
name = "custom-fill"
version = "0.1.0"

[[kind]]
name = "bracket_slot"
pattern = '^\[[A-Z]+\]$'
fill = true
"#,
    )
    .unwrap();

    let findings_before = custom_pack.run_checks(&mut doc2).unwrap();
    assert!(
        findings_before
            .iter()
            .any(|f| f.kind == "fill" && f.pattern == "bracket_slot" && f.matched == "[SUMMARY]"),
        "{findings_before:?}"
    );

    let apply_fill: ApplyFile = serde_json::from_str(
        r#"{
            "track": false,
            "operations": [
                {"op": "insert", "at": {"placeholder": "SUMMARY"}, "content": {"text": "Filled custom slot."}}
            ]
        }"#,
    )
    .unwrap();
    let rep2 = ops::apply(
        &mut doc2,
        &apply_fill,
        &ApplyOptions {
            base_dir: None,
            pack: Some(&custom_pack),
            typst: &NoTypst,
        },
    )
    .unwrap();
    assert_eq!(rep2.operations[0].changed, 1);
    let text2 = plain_text(&mut doc2, Revisions::Accepted);
    assert!(text2.contains("Filled custom slot."), "{text2}");
    assert!(!text2.contains("[SUMMARY]"), "{text2}");

    let findings_after = custom_pack.run_checks(&mut doc2).unwrap();
    assert!(
        !findings_after.iter().any(|f| f.kind == "fill"),
        "{findings_after:?}"
    );
}

#[test]
fn set_caption_handles_empty_seq_cache_and_plain_captions_without_seq() {
    for track in [false, true] {
        // Case 1: Empty SEQ cache in "Figure {SEQ}: Figure" must not replace the prefix "Figure".
        let mut doc = open_sample();
        append_body_xml(
            &mut doc,
            concat!(
                r#"<w:p>"#,
                r#"<w:bookmarkStart w:id="91" w:name="_Ref_empty_seq"/>"#,
                r#"<w:r><w:t xml:space="preserve">Figure </w:t></w:r>"#,
                r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r>"#,
                r#"<w:r><w:instrText xml:space="preserve"> SEQ Figure \* ARABIC </w:instrText></w:r>"#,
                r#"<w:r><w:fldChar w:fldCharType="separate"/></w:r>"#,
                r#"<w:r><w:fldChar w:fldCharType="end"/></w:r>"#,
                r#"<w:r><w:t xml:space="preserve">: Figure</w:t></w:r>"#,
                r#"<w:bookmarkEnd w:id="91"/>"#,
                r#"</w:p>"#,
            ),
        );
        let apply_file: ApplyFile = serde_json::from_str(&format!(
            r#"{{
                "author": "Editor",
                "track": {track},
                "operations": [
                    {{"op": "set_caption", "target": {{"label": "empty_seq"}}, "caption": "Updated"}}
                ]
            }}"#
        ))
        .unwrap();
        ops::apply(
            &mut doc,
            &apply_file,
            &ApplyOptions {
                base_dir: None,
                pack: None,
                typst: &NoTypst,
            },
        )
        .unwrap();
        let bytes = doc.to_bytes().unwrap();
        let errs = support::xsd::validate_docx(&bytes);
        assert!(errs.is_empty(), "{errs:?}");
        let text = plain_text(&mut doc, Revisions::Accepted);
        assert!(text.contains("Figure : Updated"), "track={track}: {text}");
        assert!(!text.contains("Updated : Updated"), "track={track}: {text}");

        // Case 2: Caption paragraph without a SEQ field ("Figure 1: Old") replaces "Old" in place.
        let mut doc2 = open_sample();
        append_body_xml(
            &mut doc2,
            concat!(
                r#"<w:p>"#,
                r#"<w:bookmarkStart w:id="92" w:name="_Ref_no_seq"/>"#,
                r#"<w:r><w:t>Figure 1: Old</w:t></w:r>"#,
                r#"<w:bookmarkEnd w:id="92"/>"#,
                r#"</w:p>"#,
            ),
        );
        let apply_file2: ApplyFile = serde_json::from_str(&format!(
            r#"{{
                "author": "Editor",
                "track": {track},
                "operations": [
                    {{"op": "set_caption", "target": {{"label": "no_seq"}}, "caption": "Updated"}}
                ]
            }}"#
        ))
        .unwrap();
        ops::apply(
            &mut doc2,
            &apply_file2,
            &ApplyOptions {
                base_dir: None,
                pack: None,
                typst: &NoTypst,
            },
        )
        .unwrap();
        let bytes2 = doc2.to_bytes().unwrap();
        let errs2 = support::xsd::validate_docx(&bytes2);
        assert!(errs2.is_empty(), "{errs2:?}");
        let text2 = plain_text(&mut doc2, Revisions::Accepted);
        assert!(
            text2.contains("Figure 1: Updated"),
            "track={track}: {text2}"
        );
        assert!(
            !text2.contains("Figure 1: Old: Updated"),
            "track={track}: {text2}"
        );
    }
}
