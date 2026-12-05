//! Integration tests for content-control protection, TOML packs, and
//! atomic `apply` / `fill_fields` operations.

mod support;

use std::path::Path;

use nebu_docx::content::{Block as ContentBlock, Inline as ContentInline};
use nebu_docx::ops::{self, ApplyFile, ApplyOptions, NoTypst};
use nebu_docx::pack::Pack;
use nebu_docx::revise::{self, ReplaceOptions};
use nebu_docx::{Document, Error, Locator, Place, Revisions, TextOptions, Track, WriteOptions, ns};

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
