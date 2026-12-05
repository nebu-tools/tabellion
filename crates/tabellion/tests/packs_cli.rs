//! CLI integration tests for `tabellion fill` and `tabellion apply`.

use std::path::{Path, PathBuf};
use std::process::Command;

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_tabellion"))
}

fn samples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples")
}

#[test]
fn fill_with_pack_fields_typst_and_strict_checks() {
    let dir = tempfile::tempdir().unwrap();
    let typ = dir.path().join("results.typ");
    std::fs::write(
        &typ,
        "== Site counts\n\nAll four marsh sites were visited.\n",
    )
    .unwrap();
    let out = dir.path().join("filled.docx");

    // 1. Fill succeeds and reports remaining example text findings without --strict.
    let status = Command::new(bin())
        .args([
            "fill",
            samples().join("report-template.docx").to_str().unwrap(),
            out.to_str().unwrap(),
            "--pack",
            samples().join("report.pack.toml").to_str().unwrap(),
            "--set",
            "author=A. Lark",
            "--set",
            "date=2026-06-30",
            "--at",
            "results",
            "--typst",
            typ.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let stderr = String::from_utf8_lossy(&status.stderr);
    assert!(
        stderr.contains("example_text"),
        "expected check finding on stderr: {stderr}"
    );

    // Read text back via `tabellion text`.
    let text_out = Command::new(bin())
        .args(["text", out.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(text_out.status.success());
    let text = String::from_utf8_lossy(&text_out.stdout);
    assert!(text.contains("By A. Lark, 2026-06-30."), "{text}");
    assert!(text.contains("Site counts"), "{text}");
    assert!(
        text.contains("All four marsh sites were visited."),
        "{text}"
    );
    assert!(!text.contains("{{results}}"), "{text}");

    // 2. With --strict, remaining example text causes failure and writes NOTHING.
    let strict_out = dir.path().join("strict.docx");
    let strict = Command::new(bin())
        .args([
            "fill",
            samples().join("report-template.docx").to_str().unwrap(),
            strict_out.to_str().unwrap(),
            "--pack",
            samples().join("report.pack.toml").to_str().unwrap(),
            "--set",
            "author=A. Lark",
            "--set",
            "date=2026-06-30",
            "--at",
            "results",
            "--typst",
            typ.to_str().unwrap(),
            "--strict",
        ])
        .output()
        .unwrap();
    assert_eq!(strict.status.code(), Some(3));
    assert!(!strict_out.exists(), "strict failure must not write output");
}

#[test]
fn apply_cli_runs_typst_and_writes_nothing_on_error() {
    let dir = tempfile::tempdir().unwrap();
    let ops_path = dir.path().join("ops.json");
    std::fs::write(
        &ops_path,
        r#"{
  "author": "Analyst",
  "track": true,
  "operations": [
    {"op": "insert", "at": {"placeholder": "results"}, "content": {"typst": "Survey completed in *June*."}},
    {"op": "replace_text", "target": {"bookmark": "summary"}, "find": "goes here", "with": "is ready"},
    {"op": "update_fields"}
  ]
}"#,
    )
    .unwrap();
    let out = dir.path().join("applied.docx");
    let run = Command::new(bin())
        .args([
            "apply",
            samples().join("report-template.docx").to_str().unwrap(),
            ops_path.to_str().unwrap(),
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let text_out = Command::new(bin())
        .args(["text", out.to_str().unwrap()])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&text_out.stdout);
    assert!(text.contains("Survey completed in June."), "{text}");
    assert!(text.contains("The summary is ready."), "{text}");

    // Bad operation must exit with 3, print one-line stderr, and write nothing.
    let bad_ops = dir.path().join("bad.json");
    std::fs::write(
        &bad_ops,
        r##"{
  "author": "Analyst",
  "operations": [
    {"op": "delete", "target": {"block": "#0"}}
  ]
}"##,
    )
    .unwrap();
    let bad_out = dir.path().join("bad.docx");
    let bad_run = Command::new(bin())
        .args([
            "apply",
            samples().join("report-template.docx").to_str().unwrap(),
            bad_ops.to_str().unwrap(),
            bad_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(bad_run.status.code(), Some(3));
    assert!(!bad_out.exists(), "failed apply must write nothing");
    let err_lines: Vec<&str> = std::str::from_utf8(&bad_run.stderr)
        .unwrap()
        .lines()
        .collect();
    assert_eq!(
        err_lines.len(),
        1,
        "error must be a single line: {err_lines:?}"
    );
}

#[test]
fn fill_cli_refuses_protected_kinds_for_set_and_at() {
    let dir = tempfile::tempdir().unwrap();
    let pack_path = dir.path().join("prot.pack.toml");
    std::fs::write(
        &pack_path,
        r#"
[pack]
name = "prot"
version = "0.1.0"

[[kind]]
name = "locked_author"
pattern = '\{\{author\}\}'
protect = true

[[kind]]
name = "locked_results"
pattern = '\{\{results\}\}'
protect = true

[fields.author]
placeholder = "{{author}}"
parts = ["body"]
"#,
    )
    .unwrap();
    let content_path = dir.path().join("content.json");
    std::fs::write(
        &content_path,
        r#"{"blocks":[{"type":"paragraph","content":[{"type":"text","text":"New results."}]}]}"#,
    )
    .unwrap();

    // 1. --set against protected kind fails without --allow-protected.
    let out_set = dir.path().join("out-set.docx");
    let run_set = Command::new(bin())
        .args([
            "fill",
            samples().join("report-template.docx").to_str().unwrap(),
            out_set.to_str().unwrap(),
            "--pack",
            pack_path.to_str().unwrap(),
            "--set",
            "author=BYPASSED",
        ])
        .output()
        .unwrap();
    assert_eq!(run_set.status.code(), Some(3));
    assert!(!out_set.exists());

    // 2. --at against protected kind fails without --allow-protected.
    let out_at = dir.path().join("out-at.docx");
    let run_at = Command::new(bin())
        .args([
            "fill",
            samples().join("report-template.docx").to_str().unwrap(),
            out_at.to_str().unwrap(),
            "--pack",
            pack_path.to_str().unwrap(),
            "--at",
            "results",
            "--content",
            content_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(run_at.status.code(), Some(3));
    assert!(!out_at.exists());

    // 3. Both succeed with --allow-protected.
    let out_ok = dir.path().join("out-ok.docx");
    let run_ok = Command::new(bin())
        .args([
            "fill",
            samples().join("report-template.docx").to_str().unwrap(),
            out_ok.to_str().unwrap(),
            "--pack",
            pack_path.to_str().unwrap(),
            "--set",
            "author=Allowed",
            "--at",
            "results",
            "--content",
            content_path.to_str().unwrap(),
            "--allow-protected",
        ])
        .output()
        .unwrap();
    assert!(
        run_ok.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&run_ok.stderr)
    );
    assert!(out_ok.exists());
}

#[test]
fn fill_cli_and_image_cli_respect_default_protection() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Prepare a docx with a figure (fig-wren), a protected SEQ field (999)
    //    inside siglum:bibliography, and a protected drawing inside siglum:cite:image.
    let mut doc = nebu_docx::Document::open(samples().join("report-template.docx")).unwrap();
    let survey_bytes = std::fs::read(samples().join("survey.json")).unwrap();
    let survey = nebu_docx::Content::from_json(&survey_bytes).unwrap();
    let slot = doc
        .views()
        .unwrap()
        .locate(&nebu_docx::Locator::placeholder("results").unwrap())
        .unwrap()
        .node;
    let w_opts = nebu_docx::WriteOptions::for_content(&survey, Some(samples()));
    doc.insert(nebu_docx::Place::Replace(slot), &survey.blocks, &w_opts)
        .unwrap();
    let img_bytes = {
        let views = doc.views().unwrap();
        let block = views
            .locate(&nebu_docx::Locator::label("fig-wren").unwrap())
            .unwrap();
        let idx = block
            .content
            .iter()
            .find_map(|inl| match inl {
                nebu_docx::Inline::Drawing { image, .. } => *image,
                _ => None,
            })
            .expect("figure drawing");
        let part = views.images()[idx].part.clone().expect("embedded part");
        let fig_node = block.node;
        let bytes = doc.read_part(&part).unwrap();

        let main = doc.main_part().to_string();
        let tree = doc.xml(&main).unwrap();
        // Wrap drawing run in siglum:cite:image.
        let drawing_run = tree
            .elements(fig_node)
            .unwrap()
            .find(|&n| tree.is(n, Some(nebu_docx::ns::W), "r").unwrap())
            .expect("drawing run");
        let sdt = tree
            .parse_fragment(
                r#"<w:sdt><w:sdtPr><w:tag w:val="siglum:cite:image"/></w:sdtPr><w:sdtContent/></w:sdt>"#,
                &[("w", nebu_docx::ns::W)],
            )
            .unwrap()[0];
        let content = tree
            .child(sdt, Some(nebu_docx::ns::W), "sdtContent")
            .unwrap()
            .unwrap();
        tree.insert_before(drawing_run, sdt).unwrap();
        tree.detach(drawing_run).unwrap();
        tree.append(content, drawing_run).unwrap();

        // Append protected SEQ field inside siglum:bibliography.
        let body = tree
            .child(tree.root_element(), Some(nebu_docx::ns::W), "body")
            .unwrap()
            .unwrap();
        let sect = tree.child(body, Some(nebu_docx::ns::W), "sectPr").unwrap();
        let bib = tree
            .parse_fragment(
                concat!(
                    r#"<w:sdt><w:sdtPr><w:tag w:val="siglum:bibliography"/></w:sdtPr>"#,
                    r#"<w:sdtContent><w:p>"#,
                    r#"<w:fldSimple w:instr=" SEQ Protected \* ARABIC "><w:r><w:t>999</w:t></w:r></w:fldSimple>"#,
                    r#"</w:p></w:sdtContent></w:sdt>"#,
                ),
                &[("w", nebu_docx::ns::W)],
            )
            .unwrap()[0];
        if let Some(s) = sect {
            tree.insert_before(s, bib).unwrap();
        } else {
            tree.append(body, bib).unwrap();
        }
        bytes
    };

    let input_docx = dir.path().join("protected.docx");
    doc.save(&input_docx).unwrap();
    let png_path = dir.path().join("replacement.png");
    std::fs::write(&png_path, &img_bytes).unwrap();

    // 2. `tabellion fill input output` with no changes leaves protected SEQ 999 untouched.
    let filled_out = dir.path().join("filled.docx");
    let fill_run = Command::new(bin())
        .args([
            "fill",
            input_docx.to_str().unwrap(),
            filled_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        fill_run.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&fill_run.stderr)
    );
    let text_out = Command::new(bin())
        .args(["text", filled_out.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&text_out.stdout).contains("999"));

    // 3. `tabellion image` refuses replacing the image inside siglum:cite:image.
    let img_out = dir.path().join("img-out.docx");
    let img_run = Command::new(bin())
        .args([
            "image",
            input_docx.to_str().unwrap(),
            img_out.to_str().unwrap(),
            "--target",
            "fig-wren",
            "--file",
            png_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(img_run.status.code(), Some(3));
    assert!(!img_out.exists());
}
