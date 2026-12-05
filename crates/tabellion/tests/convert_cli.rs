//! End-to-end CLI tests for `tabellion convert`.

use std::path::{Path, PathBuf};
use std::process::Command;

use nebu_docx::{Document, ns};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_tabellion")
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn template_path() -> PathBuf {
    root().join("samples/report-template.docx")
}

fn wren_png_path() -> PathBuf {
    root().join("crates/nebu-docx/tests/data/wren.png")
}

#[test]
fn cli_word_to_typst_with_keep_and_back_to_word() {
    let dir = tempfile::tempdir().unwrap();
    let src_docx = dir.path().join("source.docx");
    let typ_file = dir.path().join("report.typ");
    let out_docx = dir.path().join("rebuilt.docx");

    // Build a source docx containing a Siglum citation content control.
    let mut doc = Document::open(template_path()).unwrap();
    let main = doc.main_part().to_string();
    {
        let tree = doc.xml(&main).unwrap();
        let body = tree
            .child(tree.root_element(), Some(ns::W), "body")
            .unwrap()
            .unwrap();
        let sect_pr = tree.child(body, Some(ns::W), "sectPr").unwrap();
        let sdt = r#"<w:sdt xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml"><w:sdtPr><w:alias w:val="Siglum Citation"/><w:tag w:val="siglum:cite:alder2026"/></w:sdtPr><w:sdtContent><w:p w14:paraId="1A2B3C4D"><w:r><w:t>(Alder, 2026)</w:t></w:r></w:p></w:sdtContent></w:sdt>"#;
        let nodes = tree
            .parse_fragment(
                sdt,
                &[
                    ("w", ns::W),
                    (
                        "w14",
                        "http://schemas.microsoft.com/office/word/2010/wordml",
                    ),
                ],
            )
            .unwrap();
        for n in nodes {
            if let Some(sp) = sect_pr {
                tree.insert_before(sp, n).unwrap();
            } else {
                tree.append(body, n).unwrap();
            }
        }
    }
    doc.save(&src_docx).unwrap();

    // Step 1: Word -> Typst
    let o1 = Command::new(bin())
        .args([
            "convert",
            src_docx.to_str().unwrap(),
            typ_file.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        o1.status.success(),
        "word->typst failed: {}",
        String::from_utf8_lossy(&o1.stderr)
    );
    let report1: serde_json::Value = serde_json::from_slice(&o1.stdout).unwrap();
    assert_eq!(report1["from"], "docx");
    assert_eq!(report1["to"], "typst");
    assert_eq!(report1["kept_blocks"], 1);

    let typ_text = std::fs::read_to_string(&typ_file).unwrap();
    assert!(typ_text.contains("#keep("), "typ:\n{typ_text}");

    // Step 2: Typst -> Word with --source
    let o2 = Command::new(bin())
        .args([
            "convert",
            typ_file.to_str().unwrap(),
            out_docx.to_str().unwrap(),
            "--template",
            template_path().to_str().unwrap(),
            "--source",
            src_docx.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        o2.status.success(),
        "typst->word failed: {}",
        String::from_utf8_lossy(&o2.stderr)
    );

    let mut rebuilt = Document::open(&out_docx).unwrap();
    let controls = rebuilt.views().unwrap().content_controls();
    assert_eq!(controls.len(), 1);
    assert_eq!(
        controls[0].control.tag.as_deref(),
        Some("siglum:cite:alder2026")
    );
    assert_eq!(controls[0].text, "(Alder, 2026)");
}

#[test]
fn cli_word_to_json_and_roundtrip_with_insert_and_convert() {
    let dir = tempfile::tempdir().unwrap();
    let json_file = dir.path().join("report.json");
    let out_docx = dir.path().join("from_json.docx");
    let ins_docx = dir.path().join("inserted.docx");

    // Word -> JSON
    let o1 = Command::new(bin())
        .args([
            "convert",
            template_path().to_str().unwrap(),
            json_file.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        o1.status.success(),
        "word->json failed: {}",
        String::from_utf8_lossy(&o1.stderr)
    );

    // JSON -> Word via `convert`
    let o2 = Command::new(bin())
        .args([
            "convert",
            json_file.to_str().unwrap(),
            out_docx.to_str().unwrap(),
            "--template",
            template_path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        o2.status.success(),
        "json->word failed: {}",
        String::from_utf8_lossy(&o2.stderr)
    );

    // JSON -> Word via `insert --content`
    let o3 = Command::new(bin())
        .args([
            "insert",
            template_path().to_str().unwrap(),
            ins_docx.to_str().unwrap(),
            "--content",
            json_file.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        o3.status.success(),
        "insert --content failed: {}",
        String::from_utf8_lossy(&o3.stderr)
    );
}

#[test]
fn cli_markdown_to_word_and_path_confinement() {
    let dir = tempfile::tempdir().unwrap();
    let md_dir = dir.path().join("notes");
    std::fs::create_dir_all(&md_dir).unwrap();
    std::fs::copy(wren_png_path(), md_dir.join("wren.png")).unwrap();

    let md_file = md_dir.join("notes.md");
    std::fs::write(
        &md_file,
        "# Field Notes\n\nObserved **12** pairs at [North](https://example.org).\n\n![Wren](wren.png){#fig-wren}\n",
    )
    .unwrap();

    let out_docx = dir.path().join("notes.docx");
    let o = Command::new(bin())
        .args([
            "convert",
            md_file.to_str().unwrap(),
            out_docx.to_str().unwrap(),
            "--template",
            template_path().to_str().unwrap(),
            "--author",
            "Analyst",
        ])
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "md->word failed: {}",
        String::from_utf8_lossy(&o.stderr)
    );

    let mut doc = Document::open(&out_docx).unwrap();
    assert_eq!(doc.views().unwrap().images().len(), 1);
    assert!(!doc.views().unwrap().revisions().is_empty());

    // Now test path traversal rejection (`../outside.png`)
    let outside_png = dir.path().join("outside.png");
    std::fs::copy(wren_png_path(), &outside_png).unwrap();
    let bad_md = md_dir.join("escape.md");
    std::fs::write(&bad_md, "![Escape](../outside.png)\n").unwrap();
    let bad_out = dir.path().join("escape.docx");

    let o_bad = Command::new(bin())
        .args([
            "convert",
            bad_md.to_str().unwrap(),
            bad_out.to_str().unwrap(),
            "--template",
            template_path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!o_bad.status.success(), "traversal must fail");
    assert_eq!(o_bad.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&o_bad.stderr);
    assert!(stderr.contains("leads outside"), "stderr: {stderr}");
}

#[test]
fn cli_convert_error_exit_codes_without_panics() {
    let dir = tempfile::tempdir().unwrap();
    let md_file = dir.path().join("a.md");
    std::fs::write(&md_file, "# Hello\n").unwrap();
    let out_docx = dir.path().join("out.docx");

    // Missing --template -> exit code 2
    let o_no_tpl = Command::new(bin())
        .args([
            "convert",
            md_file.to_str().unwrap(),
            out_docx.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(o_no_tpl.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&o_no_tpl.stderr).contains("--template"),
        "stderr: {}",
        String::from_utf8_lossy(&o_no_tpl.stderr)
    );

    // Unknown extension without --to -> exit code 2
    let unknown_out = dir.path().join("out.xyz");
    let o_unknown = Command::new(bin())
        .args([
            "convert",
            template_path().to_str().unwrap(),
            unknown_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(o_unknown.status.code(), Some(2));

    // Explicit --to markdown overrides unknown extension -> exit code 0
    let o_override = Command::new(bin())
        .args([
            "convert",
            template_path().to_str().unwrap(),
            unknown_out.to_str().unwrap(),
            "--to",
            "markdown",
        ])
        .output()
        .unwrap();
    assert!(
        o_override.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&o_override.stderr)
    );

    // Missing input file -> exit code 3
    let missing_in = dir.path().join("nope.docx");
    let md_out = dir.path().join("nope.md");
    let o_missing = Command::new(bin())
        .args([
            "convert",
            missing_in.to_str().unwrap(),
            md_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(o_missing.status.code(), Some(3));
}
