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
